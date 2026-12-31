//! `inbox.*`, `inbox_folder.*` and `workflow.*`: inboxes and folders in `inbox.db`, workflows read from
//! `<config home>/workflows/*.yaml`, a poller that runs their sources (GitHub searches through `gh`, commands) and delivers what they
//! find into inboxes, and the items and their read marks in `inbox.db`. Every daemon runs its own workflows with its own `gh` login and never
//! copies them to another machine; the hub merges and routes them (`machines::route`).
//!
//! The workflows, their source statuses and the store sit in `State`, so one lock covers every read and write and a handler never
//! holds two. `gh` runs with the lock released.

use std::cell::RefCell;
use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::path::{Path, PathBuf};
use std::process::Command;
use std::rc::Rc;
use std::sync::atomic::Ordering;
use std::sync::mpsc::{Receiver, RecvTimeoutError, Sender, TryRecvError, channel};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use crate::plugin_bindings::{FillError, INPUT_PIECE};
use ::inbox::card::{self, Card, FeedNotify, Kind};
use ::inbox::github_client::{ItemRef, SearchKey};
use ::inbox::graph;
use ::inbox::notify as rules;
use ::inbox::route::{self, NodeReport};
use ::inbox::workflow::{self, CronSource, Deliver, Exec, NodeKind, Notify, NotifyLevel, Source, Workflow};
use ::inbox::{ARCHIVED_RETENTION_MS, Cursor, EVENTS_PER_ITEM, InboxError, InboxPatch, InboxRecord, InboxStore, Item, Observation, Outcome};
use base64::Engine as _;
use flows::{Kv, KvBackend, KvWrite, OverlayKv, ScriptRuntime};
use ktrlr_config_watch::{LookPace, Running, start_in_turn};
use ktrlr_ops::core::inbox::{
    DEFAULT_ITEM_LIMIT, FolderRow, InboxCreate, InboxCreateIn, InboxCreateOut, InboxDelete, InboxDeleteIn, InboxDeleteOut, InboxFolderCreate, InboxFolderCreateIn, InboxFolderDelete,
    InboxFolderDeleteIn, InboxFolderDeleteOut, InboxFolderOut, InboxFolderUpdate, InboxFolderUpdateIn, InboxItemArchive, InboxItemArchiveIn, InboxItemArchiveOut, InboxItemEvent, InboxItemImage,
    InboxItemImageIn, InboxItemImageOut, InboxItemList, InboxItemListIn, InboxItemListOut, InboxItemMark, InboxItemMarkIn, InboxItemMarkOut, InboxItemPost, InboxItemPostIn, InboxItemPostOut,
    InboxItemPr, InboxItemPrCheck, InboxItemPrIn, InboxItemPrOut, InboxItemPrReviewer, InboxItemRow, InboxItemShow, InboxItemShowIn, InboxItemShowOut, InboxList, InboxListIn, InboxListOut, InboxRow,
    InboxSeen, InboxSeenIn, InboxSeenOut, InboxUpdate, InboxUpdateIn, MAX_POST_TITLE,
};
use ktrlr_ops::core::inbox::{InboxArchiveRead, InboxArchiveReadIn, InboxArchiveReadOut};
use ktrlr_ops::core::machines::LOCAL;
use ktrlr_ops::core::workflow::{
    NodeCard, NodePorts, PreviewNode, PreviewPort, SourceRow, WorkflowChange, WorkflowChangeIn, WorkflowChangeItem, WorkflowChangeOut, WorkflowCreate, WorkflowCreateIn, WorkflowCreateOut,
    WorkflowDelete, WorkflowDeleteIn, WorkflowDeleteOut, WorkflowGet, WorkflowGetIn, WorkflowGetOut, WorkflowGraph, WorkflowList, WorkflowListIn, WorkflowListOut, WorkflowMigrate, WorkflowNodeType,
    WorkflowNodeTypes, WorkflowNodeTypesOut, WorkflowPreview, WorkflowPreviewIn, WorkflowPreviewOut, WorkflowPut, WorkflowPutIn, WorkflowPutOut, WorkflowRefresh, WorkflowRefreshIn,
    WorkflowRefreshOut, WorkflowRename, WorkflowRenameIn, WorkflowRow, WorkflowRun, WorkflowRunIn, WorkflowRunOut,
};
use ktrlr_proto::{ErrorKind, RpcError, Topic};
use notify::{RecursiveMode, Watcher};
use serde_json::{Map, Value, json};

use sessions::{ItemKind, LOCAL_MACHINE, NewNotification, Notification, NotificationKind, NotificationLevel, NotificationTarget, ReadWhich, Session, SessionError};

use crate::contain::contain;
use crate::errors::store_error;
use crate::machines::capture_command_group;
use crate::now_ms;
use crate::plugins::{self, Piece};
use crate::{Caller, Ctx, Inner, Router, State, lock};

/// The folder of `.error` files in the data home, and the old loose-workflow folder in the config home that only the drop-default
/// migration reads.
pub(crate) const DIR: &str = "workflows";
pub(crate) const WORKFLOW_EXTENSION: &str = "yaml";
/// Editors save in several steps; one reload after the burst is enough.
const DEBOUNCE: Duration = Duration::from_millis(100);
/// The poller looks again at least this often, so it notices a stop, and the workflow folder appearing, without a wake.
const LONGEST_NAP: Duration = Duration::from_secs(1);
const SHORTEST_NAP: Duration = Duration::from_millis(50);
/// How often the poller deletes expired archived items and surplus events.
const RETENTION_EVERY_MS: i64 = 5 * 60 * 1000;
/// How often the daemon asks GitHub about the pull request cards that were posted.
const PULLS_EVERY: Duration = Duration::from_secs(5 * 60);
/// The events `inbox_item.show` returns.
const SHOWN_EVENTS: usize = 100;

pub fn inbox_handlers(router: &mut Router) {
    router.bind::<InboxList>(|ctx: &mut Ctx, input| list(ctx.state, &input));
    router.bind::<InboxUpdate>(|ctx: &mut Ctx, input| update_inbox(ctx.state, &input));
    router.bind::<InboxFolderCreate>(|ctx: &mut Ctx, input| create_folder(ctx.state, &input));
    router.bind::<InboxFolderUpdate>(|ctx: &mut Ctx, input| update_folder(ctx.state, &input));
    router.bind::<InboxFolderDelete>(|ctx: &mut Ctx, input| delete_folder(ctx.state, &input));
    router.bind::<InboxItemList>(|ctx: &mut Ctx, input| item_list(ctx.state, &input));
    router.bind::<InboxItemShow>(|ctx: &mut Ctx, input| item_show(ctx.state, &input));
    router.bind::<InboxItemArchive>(|ctx: &mut Ctx, input| archive(ctx.state, &input));
    router.bind::<InboxItemMark>(|ctx: &mut Ctx, input| mark(ctx.state, &input));
    router.bind::<InboxItemImage>(|ctx: &mut Ctx, input| item_image(ctx.state, &input));
    // Free: they wait for GitHub, and the state lock must not be held meanwhile.
    router.bind_free::<InboxItemPost>(|inner, caller, input| post(inner, caller, &input));
    router.bind_free::<InboxItemPr>(|inner, _, input| item_pr(inner, &input));
    router.bind::<InboxSeen>(|ctx: &mut Ctx, input| seen(ctx.state, &input));
    router.bind::<InboxArchiveRead>(|ctx: &mut Ctx, input| archive_read(ctx.state, &input));
    // Free: the rows ask the plugin view, which the state lock does not cover.
    router.bind_free::<WorkflowList>(|inner, _, input| workflow_list(inner, &mut inner.state(), &input));
    // Free: the poller must find the lock released when a create or delete wakes it.
    router.bind_free::<InboxCreate>(|inner, _, input| create_inbox(inner, &input));
    router.bind_free::<InboxDelete>(|inner, _, input| delete_inbox(inner, &input));
    // Free: the wake takes no state lock, and the poller must not find the lock held when it runs.
    router.bind_free::<WorkflowRefresh>(|inner, _, input| refresh(inner, &input));
    router.bind_free::<WorkflowRun>(|inner, _, input| run_now(inner, &input));
    // Free: a preview polls `gh` and runs scripts, and `workflow.put` reloads the workflows, which takes the lock itself.
    router.bind_free::<WorkflowCreate>(|inner, _, input| workflow_create(inner, &input));
    router.bind_free::<WorkflowDelete>(|inner, _, input| workflow_delete(inner, &input));
    router.bind_free::<WorkflowRename>(|inner, _, input| workflow_rename(inner, &input));
    router.bind_free::<WorkflowGet>(|inner, _, input| workflow_get(inner, &input));
    router.bind_free::<WorkflowPut>(|inner, _, input| workflow_put(inner, &input));
    router.bind_free::<WorkflowChange>(|inner, _, input| workflow_change(inner, &input));
    router.bind_free::<WorkflowNodeTypes>(|inner, _, _| Ok(node_types(inner)));
    router.bind_free::<WorkflowPreview>(|inner, _, input| preview(inner, &input));
    router.bind_free::<WorkflowMigrate>(|inner, _, input| crate::inbox_migrate::migrate(inner, &input));
}

/// What the daemon keeps of the inbox beside the store.
pub(crate) struct InboxState {
    pub(crate) store: InboxStore,
    /// The last good version of each workflow, by id.
    workflows: Counted<BTreeMap<String, Workflow>>,
    /// Why the newest text of a workflow file was refused.
    errors: BTreeMap<String, String>,
    /// The input whose value on this machine would fix a refused workflow, by id. Only an id in `errors` reads it.
    input_errors: BTreeMap<String, String>,
    /// What each file held when it was last read, so an event that changes nothing reloads nothing.
    read_text: BTreeMap<String, String>,
    /// By source address, `<workflow>/<node>`.
    sources: BTreeMap<String, SourceStatus>,
    /// By script node address, `<workflow>/<node>`: what its last calls did.
    scripts: BTreeMap<String, ScriptStatus>,
    /// By notify node address: why its last poll could not record or raise a notification. A node that worked has no entry.
    notify_errors: BTreeMap<String, String>,
    /// By start node address: why its last starts failed. A node whose last starts worked has no entry.
    start_errors: BTreeMap<String, String>,
    /// By start node address: the turn its start threads take (`workflow_starts`).
    start_turns: BTreeMap<String, Arc<Mutex<()>>>,
    /// How many times each workflow was loaded, so the poller knows when to compile its scripts again.
    generations: Counted<BTreeMap<String, u64>>,
    /// What each source returned in its last poll, by source address, for `workflow.preview`. The settings it was polled with come first.
    snapshots: BTreeMap<String, (String, Vec<Value>)>,
    /// Where each workflow file in force or refused was read from, by id.
    files: Counted<BTreeMap<String, WorkflowFile>>,
    /// The inbox each plugin's `plugin.yaml` keys are bound to on this machine, by plugin and key (`plugin_bindings`).
    bound: Counted<BTreeMap<String, BTreeMap<String, String>>>,
    /// The polled sources, and the `wiring` they were worked out at.
    planned: Option<([u64; 5], Arc<Vec<Job>>)>,
}

/// A value that counts each time it was borrowed for a change, so what is worked out from it is worked out again only then, and a new
/// place that changes it cannot forget to say so.
#[derive(Default)]
struct Counted<T> {
    value: T,
    changes: u64,
}

impl<T> std::ops::Deref for Counted<T> {
    type Target = T;

    fn deref(&self) -> &T {
        &self.value
    }
}

impl<T> std::ops::DerefMut for Counted<T> {
    fn deref_mut(&mut self) -> &mut T {
        self.changes += 1;
        &mut self.value
    }
}

/// One workflow file the loader read.
#[derive(Clone)]
struct WorkflowFile {
    path: PathBuf,
    /// How errors and `config.invalid` name it (`shown_path`).
    shown: String,
    /// The plugin it belongs to, for its problems.
    plugin: Option<String>,
    /// Ops may change it (`plugins::WorkflowFolder::writable`).
    writable: bool,
}

/// What an exec node's process gets from its workflow's plugin: env, and the folder it starts in unless the node names one.
#[derive(Default)]
struct PluginProcess {
    env: Vec<(String, String)>,
    cwd: Option<PathBuf>,
}

fn plugin_process(inner: &Inner, workflow: &str) -> PluginProcess {
    let plugin = inner.state().inbox.files.get(workflow).and_then(|file| file.plugin.clone());
    let Some(plugin) = plugin else { return PluginProcess::default() };
    match crate::plugin_bindings::process_env(inner, &plugin) {
        Some((env, folder)) => PluginProcess { env, cwd: Some(folder) },
        None => PluginProcess::default(),
    }
}

impl InboxState {
    pub(crate) fn set_start_error(&mut self, address: &str, error: Option<String>) {
        match error {
            Some(error) => self.start_errors.insert(address.to_owned(), error),
            None => self.start_errors.remove(address),
        };
    }

    pub(crate) fn start_turn(&mut self, address: &str) -> Arc<Mutex<()>> {
        Arc::clone(self.start_turns.entry(address.to_owned()).or_default())
    }

    pub(crate) fn new(store: InboxStore) -> Self {
        InboxState {
            store,
            workflows: Counted::default(),
            input_errors: BTreeMap::new(),
            errors: BTreeMap::new(),
            read_text: BTreeMap::new(),
            sources: BTreeMap::new(),
            scripts: BTreeMap::new(),
            notify_errors: BTreeMap::new(),
            start_errors: BTreeMap::new(),
            start_turns: BTreeMap::new(),
            generations: Counted::default(),
            snapshots: BTreeMap::new(),
            files: Counted::default(),
            bound: Counted::default(),
            planned: None,
        }
    }

    pub(crate) fn in_memory() -> Self {
        Self::new(InboxStore::open_in_memory().expect("an in-memory database opens"))
    }

    /// Whether `id` is an inbox a person made. A session's own inbox is no destination: workflows, plugin keys and tags do not know it.
    pub(crate) fn has_inbox(&self, id: &str) -> bool {
        self.store.inbox(id).is_ok_and(|inbox| inbox.session.is_none())
    }

    /// The routes whose inbox still exists. A poll works out its routes before it takes the state lock to write them, so an inbox
    /// can be deleted in between, and its items must not come back as members of an inbox that is gone (t-n5qx7ikz).
    fn existing_routes(&self, routes: Vec<(String, Vec<String>)>) -> Vec<(String, Vec<String>)> {
        routes.into_iter().filter(|(inbox, _)| self.has_inbox(inbox)).collect()
    }

    /// A workflow file counts while it is listed, also when its newest text failed to read: `workflow.list` still shows it.
    pub(crate) fn has_workflow(&self, id: &str) -> bool {
        self.workflows.contains_key(id) || self.errors.contains_key(id)
    }

    pub(crate) fn has_folder(&self, id: &str) -> bool {
        self.store.has_folder(id).unwrap_or(false)
    }

    /// The inbox on this machine a deliver node of `workflow` names, whether or not it exists: its id, or for `$inbox.<key>` the inbox
    /// this machine bound the key of the workflow's plugin to. Err says why there is none here.
    fn local_target(&self, workflow: &str, deliver: &Deliver) -> Result<String, String> {
        if let Some(key) = deliver.binding() {
            let Some(plugin) = self.files.get(workflow).and_then(|file| file.plugin.as_deref()) else {
                return Err(format!("$inbox.{key} needs the workflow to belong to a plugin"));
            };
            return self.bound.get(plugin).and_then(|keys| keys.get(key)).cloned().ok_or_else(|| format!("plugin {plugin} binds no inbox {key} on this machine: declare it in plugin.yaml inboxes"));
        }
        match deliver.target() {
            (None | Some(LOCAL), id) => Ok(id.to_owned()),
            (Some(_), _) => Err("delivery to another machine comes later".to_owned()),
        }
    }

    /// What is wrong with a deliver node of `workflow`, if anything.
    fn deliver_error(&self, workflow: &str, deliver: &Deliver) -> Option<String> {
        match self.local_target(workflow, deliver) {
            Err(error) => Some(error),
            Ok(id) if !self.has_inbox(&id) => Some(format!("no inbox `{id}` on this machine")),
            Ok(_) => None,
        }
    }

    /// The ids of the workflows that have a deliver node naming `inbox`, sorted.
    fn delivering(&self, inbox: &str) -> Vec<String> {
        self.workflows
            .values()
            .filter(|workflow| workflow.nodes.iter().any(|node| matches!(&node.kind, NodeKind::Deliver(deliver) if self.local_target(&workflow.id, deliver).as_deref() == Ok(inbox))))
            .map(|workflow| workflow.id.clone())
            .collect()
    }

    /// The deliver nodes a source reaches, each with the inbox it fills: None when the inbox is missing, unbound or on another machine.
    fn deliveries(&self, workflow: &Workflow, source: &str) -> Result<Vec<(String, Option<String>)>, InboxError> {
        let mut reached = Vec::new();
        for node in workflow.deliveries_of(source) {
            let NodeKind::Deliver(deliver) = &node.kind else { continue };
            let target = match self.local_target(&workflow.id, deliver) {
                Ok(id) if self.has_inbox(&id) => Some(id),
                _ => None,
            };
            reached.push((node.id.clone(), target));
        }
        Ok(reached)
    }

    /// Everything `sync_sources` reads, as change counts.
    fn wiring(&self) -> [u64; 5] {
        [self.workflows.changes, self.generations.changes, self.files.changes, self.bound.changes, self.store.wiring_changes()]
    }

    /// Replaces the inboxes this machine bound each plugin's keys to. True when that changed.
    pub(crate) fn set_bound(&mut self, bound: BTreeMap<String, BTreeMap<String, String>>) -> bool {
        if *self.bound == bound {
            return false;
        }
        *self.bound = bound;
        true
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
    /// Set with `force` by `workflow.refresh`: the poll asks the source again even when another source just did.
    refresh: bool,
    /// The workflow did not run at a turn since the source's last poll.
    was_off: bool,
}

/// What `Inner` holds for the inbox: the poller's wake and the workflow folder's watch.
#[derive(Default)]
pub(crate) struct Runtime {
    wake: Mutex<Option<Sender<()>>>,
    /// A watch per workflow folder that exists, and the folders the last plan named, so a change of plan reloads.
    watch: Mutex<Watches>,
    /// One reload at a time: the watcher and the poller both reload, and two that read the same edit would apply it twice.
    reloading: Mutex<()>,
}

/// Every workflow in force, as `(id, title)`.
pub(crate) fn workflow_titles(state: &State) -> Vec<(String, String)> {
    state.inbox.workflows.values().map(|workflow| (workflow.id.clone(), workflow.name.clone())).collect()
}

/// Each workflow's id, title and what starts it: its sources' triggers in node order, each once. None for a workflow with no source.
pub(crate) fn workflow_triggers(state: &State) -> Vec<(String, String, Option<String>)> {
    state
        .inbox
        .workflows
        .values()
        .map(|workflow| {
            let mut triggers: Vec<String> = Vec::new();
            for node in &workflow.nodes {
                if let NodeKind::Source(source) = &node.kind {
                    let trigger = source.trigger();
                    if !triggers.contains(&trigger) {
                        triggers.push(trigger);
                    }
                }
            }
            (workflow.id.clone(), workflow.name.clone(), (!triggers.is_empty()).then(|| triggers.join(", ")))
        })
        .collect()
}

pub(crate) fn workflow_ids(state: &State) -> Vec<String> {
    state.inbox.workflows.keys().cloned().collect()
}

/// Tells subscribers to list workflow `id` again, with the error its file has now. Nothing goes out for one that left meanwhile: its
/// removal sent an event.
pub(crate) fn publish_workflow(state: &mut State, id: &str) {
    if state.inbox.workflows.contains_key(id) {
        let error = state.inbox.errors.get(id).cloned();
        state.hub.publish(Topic::Inbox, "workflow.changed", json!({ "machine": LOCAL, "workflow": id, "error": error }));
    }
}

fn no_inbox(inbox: &str) -> RpcError {
    RpcError::new(ErrorKind::NotFound, format!("no inbox {inbox:?}")).hint("inbox.list shows the inboxes")
}

/// The id of an op's `inbox`, `folder` or `workflow` input. The hub strips the machine part; one that is still there means the machine is this one.
fn own_id(input: &str) -> &str {
    input.strip_prefix(&format!("{LOCAL}/")).unwrap_or(input)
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

/// The `inbox` snapshot: the counts of every inbox.
pub(crate) fn snapshot(state: &State) -> Vec<Value> {
    state.inbox.store.inboxes().unwrap_or_default().iter().filter_map(|inbox| counts_json(state, &inbox.id)).collect()
}

fn list(state: &mut State, input: &InboxListIn) -> Result<InboxListOut, RpcError> {
    if let Some(reference) = &input.session {
        return session_list(state, reference);
    }
    let mut folders = Vec::new();
    for folder in state.inbox.store.folders().map_err(store_error)? {
        let tags = state.sessions.item_tags((LOCAL_MACHINE, ItemKind::Folder, &folder.id)).map_err(store_error)?;
        folders.push(FolderRow { id: folder.id, machine: LOCAL.to_owned(), name: folder.name, parent: folder.parent, position: folder.position, collapsed: folder.collapsed, tags });
    }
    let mut inboxes = Vec::new();
    for inbox in state.inbox.store.inboxes().map_err(store_error)?.into_iter().filter(|inbox| inbox.session.is_none()) {
        let tags = state.sessions.item_tags((LOCAL_MACHINE, ItemKind::Inbox, &inbox.id)).map_err(store_error)?;
        let folder_tags = enclosing_tags(&folders, inbox.folder.as_deref());
        inboxes.push(inbox_row(state, inbox, tags, folder_tags)?);
    }
    Ok(InboxListOut { inboxes, folders, machines: Vec::new() })
}

fn session_list(state: &mut State, reference: &str) -> Result<InboxListOut, RpcError> {
    let session = state.sessions.resolve(reference).map_err(crate::errors::store_error)?;
    let inboxes = match state.inbox.store.session_inbox(&session.id).map_err(store_error)? {
        Some(mut inbox) => {
            inbox.title = session.name;
            vec![inbox_row(state, inbox, Vec::new(), Vec::new())?]
        }
        None => Vec::new(),
    };
    Ok(InboxListOut { inboxes, folders: Vec::new(), machines: Vec::new() })
}

fn inbox_row(state: &State, inbox: InboxRecord, tags: Vec<String>, folder_tags: Vec<String>) -> Result<InboxRow, RpcError> {
    let counts = state.inbox.store.counts(&inbox.id).map_err(store_error)?;
    Ok(InboxRow {
        id: inbox.id,
        machine: LOCAL.to_owned(),
        title: inbox.title,
        folder: inbox.folder,
        position: inbox.position,
        unread: counts.unread,
        open: counts.open,
        notify: inbox.notify.into(),
        cards: inbox.cards.into(),
        tags,
        folder_tags,
        session: inbox.session,
    })
}

fn refuse_session_inbox(state: &State, id: &str) -> Result<(), RpcError> {
    if state.inbox.store.inbox(id).is_ok_and(|inbox| inbox.session.is_some()) {
        return Err(RpcError::new(ErrorKind::Conflict, format!("inbox {id} is a session's own: it cannot be changed or deleted"))
            .hint("only its cards (full or short) can change; it goes when its session is recycled or deleted"));
    }
    Ok(())
}

fn inbox_out(inbox: ::inbox::InboxRecord) -> InboxCreateOut {
    InboxCreateOut { id: inbox.id, machine: LOCAL.to_owned(), title: inbox.title, folder: inbox.folder, notify: inbox.notify.into(), cards: inbox.cards.into() }
}

/// Tells subscribers an inbox was made or changed, with its counts and where it sits.
fn publish_inbox(state: &mut State, inbox: &::inbox::InboxRecord) {
    let counts = state.inbox.store.counts(&inbox.id).unwrap_or_default();
    state.hub.publish(
        Topic::Inbox,
        "inbox.changed",
        json!({ "machine": LOCAL, "inbox": inbox.id, "unread": counts.unread, "open": counts.open, "title": inbox.title, "folder": inbox.folder, "notify": inbox.notify.as_str(), "cards": inbox.cards.as_str() }),
    );
}

fn create_inbox(inner: &Arc<Inner>, input: &InboxCreateIn) -> Result<InboxCreateOut, RpcError> {
    let folder = input.folder.as_deref().map(own_id);
    let created = {
        let mut state = inner.state();
        let created = state.inbox.store.create_inbox(&input.title, folder, now_ms()).map_err(store_error)?;
        publish_inbox(&mut state, &created);
        created
    };
    // A deliver node that named this id before it existed starts delivering now.
    wake(inner);
    Ok(inbox_out(created))
}

/// The inboxes and folders of this machine, for `plugin_bindings`: (id, title, folder) and (id, name, parent).
pub(crate) fn inboxes_and_folders(state: &State) -> Result<(Vec<::inbox::InboxRecord>, Vec<::inbox::FolderRecord>), String> {
    let mut inboxes = state.inbox.store.inboxes().map_err(|e| e.to_string())?;
    inboxes.retain(|inbox| inbox.session.is_none());
    Ok((inboxes, state.inbox.store.folders().map_err(|e| e.to_string())?))
}

/// Makes an inbox for a plugin's binding, as `inbox.create` does, and a top-level folder named `folder` first when there is none.
pub(crate) fn make_inbox(state: &mut State, title: &str, folder: Option<&str>) -> Result<String, String> {
    let folder_id = match folder {
        None => None,
        Some(name) => {
            let folders = state.inbox.store.folders().map_err(|e| e.to_string())?;
            let found = folders.iter().filter(|known| known.name == name).min_by_key(|known| known.parent.is_some()).map(|known| known.id.clone());
            match found {
                Some(id) => Some(id),
                None => {
                    let made = state.inbox.store.create_folder(name, None).map_err(|e| e.to_string())?;
                    publish_folder(state, &made);
                    Some(made.id)
                }
            }
        }
    };
    let made = state.inbox.store.create_inbox(title, folder_id.as_deref(), now_ms()).map_err(|e| e.to_string())?;
    publish_inbox(state, &made);
    Ok(made.id)
}

fn update_inbox(state: &mut State, input: &InboxUpdateIn) -> Result<InboxCreateOut, RpcError> {
    // A session's own inbox follows its session, but how much of a card its list shows is the person's choice (Hayden, t-52v99iuv).
    let only_cards = input.cards.is_some() && input.title.is_none() && input.folder.is_none() && input.position.is_none() && input.before.is_none() && input.notify.is_none();
    if !only_cards {
        refuse_session_inbox(state, own_id(&input.inbox))?;
    }
    let folder = input.folder.as_deref().map(own_id).map(|id| if id.is_empty() { None } else { Some(id) });
    let patch = InboxPatch {
        title: input.title.as_deref(),
        folder,
        position: input.position,
        before: own_parent(input.before.as_deref()),
        notify: input.notify.map(Into::into),
        cards: input.cards.map(Into::into),
    };
    let updated = state.inbox.store.update_inbox(own_id(&input.inbox), patch).map_err(store_error)?;
    publish_inbox(state, &updated);
    Ok(inbox_out(updated))
}

fn delete_inbox(inner: &Arc<Inner>, input: &InboxDeleteIn) -> Result<InboxDeleteOut, RpcError> {
    let id = own_id(&input.inbox);
    {
        let mut state = inner.state();
        refuse_session_inbox(&state, id)?;
        if !state.inbox.has_inbox(id) {
            return Err(no_inbox(id));
        }
        let feeders = state.inbox.delivering(id);
        if !feeders.is_empty() && !input.force {
            let names: Vec<String> = feeders.iter().map(|workflow| state.inbox.workflows.get(workflow).map_or_else(|| workflow.clone(), |known| format!("{} ({workflow})", known.name))).collect();
            return Err(RpcError::new(ErrorKind::Conflict, format!("inbox {id} is delivered to by {}", names.join(", "))).hint("remove the deliver nodes, or pass force to delete the inbox anyway"));
        }
        state.inbox.store.delete_inbox(id).map_err(store_error)?;
        state.sessions.set_item_tags((LOCAL_MACHINE, ItemKind::Inbox, id), &[]).map_err(store_error)?;
        state.hub.publish(Topic::Tags, "tag.changed", json!({ "kind": "inbox", "id": id, "tags": Vec::<String>::new() }));
        state.hub.publish(Topic::Inbox, "inbox.deleted", json!({ "machine": LOCAL, "inbox": id }));
    }
    wake(inner);
    crate::plugins::rebind_soon(inner);
    Ok(InboxDeleteOut { id: id.to_owned(), machine: LOCAL.to_owned() })
}

/// The tags of `folder` and every folder around it, innermost first, each once. A loop in the rows ends the walk.
fn enclosing_tags(folders: &[FolderRow], folder: Option<&str>) -> Vec<String> {
    let mut tags: Vec<String> = Vec::new();
    let mut at = folder;
    let mut walked = 0;
    while let Some(row) = at.and_then(|id| folders.iter().find(|f| f.id == id)) {
        for tag in &row.tags {
            if !tags.iter().any(|t| t.eq_ignore_ascii_case(tag)) {
                tags.push(tag.clone());
            }
        }
        walked += 1;
        if walked > folders.len() {
            break;
        }
        at = row.parent.as_deref();
    }
    tags
}

fn folder_out(folder: ::inbox::FolderRecord) -> InboxFolderOut {
    InboxFolderOut { id: folder.id, machine: LOCAL.to_owned(), name: folder.name, parent: folder.parent, position: folder.position, collapsed: folder.collapsed }
}

fn publish_folder(state: &mut State, folder: &::inbox::FolderRecord) {
    state.hub.publish(Topic::Inbox, "inbox.folder.changed", json!({ "machine": LOCAL, "folder": folder.id, "name": folder.name, "parent": folder.parent, "collapsed": folder.collapsed }));
}

/// A folder input's bare id: `""` (and `local/`) is no folder.
fn own_parent(parent: Option<&str>) -> Option<Option<&str>> {
    parent.map(own_id).map(|id| (!id.is_empty()).then_some(id))
}

fn create_folder(state: &mut State, input: &InboxFolderCreateIn) -> Result<InboxFolderOut, RpcError> {
    let folder = state.inbox.store.create_folder(&input.name, own_parent(input.parent.as_deref()).flatten()).map_err(store_error)?;
    publish_folder(state, &folder);
    Ok(folder_out(folder))
}

fn update_folder(state: &mut State, input: &InboxFolderUpdateIn) -> Result<InboxFolderOut, RpcError> {
    let folder = state
        .inbox
        .store
        .update_folder(
            own_id(&input.folder),
            ::inbox::FolderPatch {
                name: input.name.as_deref(),
                parent: own_parent(input.parent.as_deref()),
                position: input.position,
                collapsed: input.collapsed,
                before: own_parent(input.before.as_deref()),
            },
        )
        .map_err(store_error)?;
    publish_folder(state, &folder);
    Ok(folder_out(folder))
}

fn delete_folder(state: &mut State, input: &InboxFolderDeleteIn) -> Result<InboxFolderDeleteOut, RpcError> {
    let id = own_id(&input.folder);
    let moved = state.inbox.store.delete_folder(id).map_err(store_error)?;
    state.sessions.set_item_tags((LOCAL_MACHINE, ItemKind::Folder, id), &[]).map_err(store_error)?;
    state.hub.publish(Topic::Tags, "tag.changed", json!({ "kind": "folder", "id": id, "tags": Vec::<String>::new() }));
    state.hub.publish(Topic::Inbox, "inbox.folder.deleted", json!({ "machine": LOCAL, "folder": id, "moved": moved.inboxes, "moved_folders": moved.folders }));
    Ok(InboxFolderDeleteOut { id: id.to_owned(), machine: LOCAL.to_owned(), moved: moved.inboxes, moved_folders: moved.folders })
}

/// What the cards of one answer hold at most, well under the longest line the socket takes. The next page has the rest.
const MAX_LIST_BYTES: usize = 6 << 20;

fn item_list(state: &mut State, input: &InboxItemListIn) -> Result<InboxItemListOut, RpcError> {
    if !state.inbox.store.has_inbox(&input.inbox).map_err(store_error)? {
        return Err(no_inbox(&input.inbox));
    }
    let limit = input.limit.unwrap_or(DEFAULT_ITEM_LIMIT);
    let before = match input.before.as_deref() {
        None => None,
        Some(text) => Some(Cursor::parse(text).ok_or_else(|| RpcError::new(ErrorKind::Invalid, format!("before {text:?} is not a cursor")).hint("pass the next of the previous answer"))?),
    };
    let mut rows = state.inbox.store.list(&input.inbox, input.archived, limit + 1, before.as_ref()).map_err(store_error)?;
    let asks: Vec<Option<Value>> = rows.iter().map(|row| ask_of_card(state, &row.item.card)).collect();
    let fit = rows.iter().zip(&asks).scan(0, |bytes, (row, ask)| {
        *bytes += row.item.card.body.len() + serde_json::to_string(&row.item.card.data).map_or(0, |data| data.len()) + ask.as_ref().map_or(0, |ask| ask.to_string().len());
        Some(*bytes)
    });
    let limit = limit.min(fit.take_while(|bytes| *bytes <= MAX_LIST_BYTES).count().max(1));
    let more = rows.len() > limit;
    rows.truncate(limit);
    let sort_key = |item: &Item| if input.archived { item.archived_at.unwrap_or_default() } else { item.last_event_at };
    let next = more.then(|| rows.last().map(|row| Cursor { at: sort_key(&row.item), id: row.item.id.clone() }.to_string())).flatten();
    let reach = ItemTagReach::of(state, &input.inbox)?;
    let items = rows
        .into_iter()
        .zip(asks)
        .map(|(row, ask)| {
            let tags = reach.tags(row.item.card.data.get("repo").and_then(Value::as_str));
            InboxItemRow {
                id: row.item.id,
                machine: LOCAL.to_owned(),
                card: row.item.card.into(),
                last_event_at: row.item.last_event_at,
                unread: row.unread,
                archived_at: row.item.archived_at,
                archived_actor: row.item.archived_actor,
                archived_reason: row.item.archived_reason,
                tags,
                ask,
            }
        })
        .collect();
    Ok(InboxItemListOut { machine: LOCAL.to_owned(), inbox: input.inbox.clone(), items, next })
}

/// The tags an inbox's items carry: the inbox's, its folder's and their repository's, all as this machine keeps them.
/// Items have no tags of their own: they come and go with their source, so a project reaches them through its repositories and inboxes.
struct ItemTagReach {
    inbox: Vec<String>,
    repos: Vec<(String, Vec<String>)>,
}

impl ItemTagReach {
    fn of(state: &State, inbox: &str) -> Result<ItemTagReach, RpcError> {
        let mut tags = state.sessions.item_tags((LOCAL_MACHINE, ItemKind::Inbox, inbox)).map_err(store_error)?;
        if let Some(folder) = state.inbox.store.inbox(inbox).map_err(store_error)?.folder {
            tags.extend(state.sessions.item_tags((LOCAL_MACHINE, ItemKind::Folder, &folder)).map_err(store_error)?);
        }
        let repos = state.sessions.tagged(ItemKind::Repo).map_err(store_error)?.into_iter().filter(|(machine, _, _)| machine == LOCAL_MACHINE).map(|(_, repo, tags)| (repo, tags)).collect();
        Ok(ItemTagReach { inbox: tags, repos })
    }

    fn tags(&self, repo: Option<&str>) -> Vec<String> {
        let of_repo = repo.and_then(|repo| self.repos.iter().find(|(r, _)| r.eq_ignore_ascii_case(repo))).map(|(_, tags)| tags.as_slice()).unwrap_or_default();
        let mut tags: Vec<String> = Vec::new();
        for tag in self.inbox.iter().chain(of_repo) {
            if !tags.iter().any(|t| t.eq_ignore_ascii_case(tag)) {
                tags.push(tag.clone());
            }
        }
        tags
    }
}

fn item_show(state: &mut State, input: &InboxItemShowIn) -> Result<InboxItemShowOut, RpcError> {
    let item = state.inbox.store.get(&input.item).map_err(store_error)?;
    let inboxes = state.inbox.store.inboxes_of(&item.id).map_err(store_error)?;
    let events = state.inbox.store.events(&item.id, SHOWN_EVENTS).map_err(store_error)?;
    let events =
        events.into_iter().map(|e| InboxItemEvent { kind: e.kind, transition: e.transition, attention: e.attention, summary: e.summary, detail: e.detail, created_at: e.created_at }).collect();
    let ask = ask_of_card(state, &item.card);
    Ok(InboxItemShowOut {
        ask,
        id: item.id,
        machine: LOCAL.to_owned(),
        card: item.card.into(),
        key_kind: item.key_kind,
        key_scope: item.key_scope,
        key_id: item.key_id,
        first_seen_at: item.first_seen_at,
        last_event_at: item.last_event_at,
        inboxes,
        archived_at: item.archived_at,
        archived_actor: item.archived_actor,
        archived_reason: item.archived_reason,
        events,
    })
}

/// The ask a question card points at, as it is now. None for every other card, and when the ask is gone.
fn ask_of_card(state: &State, card: &Card) -> Option<Value> {
    let id = (card.kind == Kind::Question).then(|| card.data.get("ask")?.as_str()).flatten()?;
    crate::asks::as_json(state, id)
}

/// The host and pull request a card is about: what a GitHub source keyed it by, else what its link names.
fn pull_of(item: &Item) -> Option<(String, ItemRef)> {
    if item.card.kind != Kind::Pr {
        return None;
    }
    if item.key_kind == "github" { ItemRef::parse(&item.key_id).map(|pull| (item.key_scope.clone(), pull)) } else { card::pull_of_url(&item.card.url) }
}

/// The host as the GitHub client takes it: None for github.com.
fn account(host: &str) -> Option<&str> {
    (host != ::inbox::github::DEFAULT_HOST).then_some(host)
}

fn item_pr(inner: &Arc<Inner>, input: &InboxItemPrIn) -> Result<InboxItemPrOut, RpcError> {
    let item = inner.state().inbox.store.get(&input.item).map_err(store_error)?;
    let Some((host, pull)) = pull_of(&item) else {
        return Err(RpcError::new(ErrorKind::Invalid, format!("{} is not a pull request card", input.item)));
    };
    let detail = inner.github.pull_detail(&inner.options.gh_program, account(&host), &pull).map_err(|error| RpcError::new(ErrorKind::Unavailable, error))?;
    Ok(InboxItemPrOut {
        id: item.id,
        machine: LOCAL.to_owned(),
        reviewers: detail.reviewers.iter().map(|r| InboxItemPrReviewer { login: r.login.clone(), state: wire_name(&r.state) }).collect(),
        checks: detail.checks.iter().map(|c| InboxItemPrCheck { name: c.name.clone(), state: wire_name(&c.state), url: c.url.clone() }).collect(),
    })
}

/// The snake_case word a unit enum serializes to.
fn wire_name(state: &impl serde::Serialize) -> String {
    serde_json::to_value(state).ok().and_then(|word| word.as_str().map(str::to_owned)).unwrap_or_default()
}

fn archive(state: &mut State, input: &InboxItemArchiveIn) -> Result<InboxItemArchiveOut, RpcError> {
    let done = state.inbox.store.set_archived(&input.item, input.archived, now_ms()).map_err(store_error)?;
    if done.changed {
        announce_item(state, &done.item.id).map_err(store_error)?;
        if input.archived {
            read_card_notifications(state, LOCAL_MACHINE, Read::Card(&done.item.id))?;
        }
    }
    let item = done.item;
    Ok(InboxItemArchiveOut {
        id: item.id,
        machine: LOCAL.to_owned(),
        archived: item.archived_at.is_some(),
        archived_at: item.archived_at,
        archived_actor: item.archived_actor,
        archived_reason: item.archived_reason,
    })
}

/// The session whose inbox a post goes to: the one the call names, else the caller's own. A caller whose session holds no name any more has none.
pub(crate) fn posting_session(state: &State, caller: Option<&Caller>, given: Option<&str>) -> Result<Option<Session>, RpcError> {
    let Some(reference) = given else {
        let own = caller.filter(|caller| caller.foreign_machine.is_none()).and_then(|caller| state.sessions.get(&caller.id).ok());
        return Ok(own.filter(|session| session.state.holds_name()));
    };
    let session = state.sessions.resolve(reference).map_err(crate::errors::store_error)?;
    if !session.state.holds_name() {
        return Err(RpcError::new(ErrorKind::Conflict, format!("session {} is {}: it has no inbox", session.id, session.state.as_str())));
    }
    Ok(Some(session))
}

fn nowhere() -> RpcError {
    RpcError::new(ErrorKind::Invalid, "this call comes from no session, so it names no place for the card").hint("give an inbox (inbox.list shows them) or session")
}

/// Posts one card to the session's inbox and to the named one. A key names one card within each: the card of the named inbox that has
/// it, else the session's. Its item keeps the key scope it was first posted with, so it is updated by id.
fn post(inner: &Arc<Inner>, caller: Option<&Caller>, input: &InboxItemPostIn) -> Result<InboxItemPostOut, RpcError> {
    let named = input.inbox.as_deref();
    let check = |state: &State| {
        if let Some(inbox) = named
            && !state.inbox.has_inbox(inbox)
        {
            return Err(no_inbox(inbox));
        }
        let session = posting_session(state, caller, input.session.as_deref())?;
        if session.is_none() && named.is_none() {
            return Err(nowhere());
        }
        Ok(session)
    };
    check(&inner.state())?;
    let url = input.url.as_deref().map(str::trim).unwrap_or_default().to_owned();
    let mut card = Card {
        title: input.title.trim().to_owned(),
        url: url.clone(),
        body: input.body.clone().filter(|body| !body.trim().is_empty()).unwrap_or_default(),
        level: input.level.into(),
        urgent: input.urgent,
        kind: input.kind.into(),
        state: String::new(),
        data: input.data.clone().unwrap_or_default(),
    };
    let image = if card.kind == Kind::Image { Some(crate::inbox_image::read(&mut card.data)?) } else { None };
    // None when GitHub did not answer: the card keeps what it knew and the next look at the posted pull requests fills it in.
    let facts = if card.kind == Kind::Pr { pull_facts(inner, &url)? } else { None };
    let key = match &input.key {
        Some(key) => key.clone(),
        None if card.kind == Kind::Pr => url,
        None => ktrlr_kernel::random_id("post-"),
    };

    let mut state = inner.state();
    // Asked again: the inbox or the session can go while GitHub answers.
    let session = check(&state)?;
    let store = &state.inbox.store;
    let own_before = match &session {
        Some(session) => store.session_inbox(&session.id).map_err(store_error)?,
        None => None,
    };
    let held = |inbox: Option<&str>| inbox.map(|inbox| store.posted_card(inbox, &key)).transpose().map(Option::flatten).map_err(store_error);
    let in_named = held(named)?;
    let in_own = held(own_before.as_ref().map(|inbox| inbox.id.as_str()))?;
    let own_id = own_before.as_ref().map(|inbox| inbox.id.as_str());
    let (before, displaced) = match (in_named, in_own) {
        (Some(card), own_card) => {
            let displaced = own_card.filter(|own_card| own_card.id != card.id).map(|own_card| own_card.id);
            (Some(card), displaced)
        }
        // New words do not reach an inbox this post does not name: a key like `status` can name one card per inbox.
        (None, Some(own_card)) => {
            let elsewhere = store.inboxes_of(&own_card.id).map_err(store_error)?.iter().any(|inbox| Some(inbox.as_str()) != own_id);
            let splits = elsewhere && (named.is_some() || says_something_new(&own_card.card, &card));
            if splits { (None, Some(own_card.id)) } else { (Some(own_card), None) }
        }
        (None, None) => (None, None),
    };
    if card.kind == Kind::Pr {
        (card.state, card.data) = match (facts, &before) {
            (Some(facts), _) => facts,
            (None, Some(before)) if before.card.kind == Kind::Pr && before.card.url == card.url => (before.card.state.clone(), before.card.data.clone()),
            (None, _) => ("open".to_owned(), Map::new()),
        };
    }
    let now = now_ms();
    let own = match &session {
        Some(session) => Some(state.inbox.store.ensure_session_inbox(&session.id, &session.name, now).map_err(store_error)?.id),
        None => None,
    };
    let mut scope = named.map(str::to_owned).or_else(|| own.clone()).ok_or_else(nowhere)?;
    let store = &mut state.inbox.store;
    // A card the session let go of can still hold this key under the session's scope.
    if before.is_none() && store.find(::inbox::POST, &scope, &key).map_err(store_error)?.is_some() {
        scope = ktrlr_kernel::random_id(&format!("{scope}#"));
    }
    let observation = Observation { key_kind: ::inbox::POST.to_owned(), key_scope: scope, key_id: key.clone(), updated_at: 0, card };
    let (id, outcome) = match &before {
        Some(before) => (before.id.clone(), store.update(&before.id, &observation, now).map_err(store_error)?),
        None => store.upsert(&observation, now).map_err(store_error)?,
    };
    store.set_image(&id, image.as_ref().map(|image| (image.media_type, image.bytes.as_slice()))).map_err(store_error)?;
    let mut new_in = Vec::new();
    for inbox in own.iter().map(String::as_str).chain(named) {
        if store.add_member(inbox, &id, ::inbox::POST).map_err(store_error)? {
            new_in.push(inbox.to_owned());
        }
    }
    // The session's inbox does not count: a card the person archived or read in the named inbox stays so when a session repeats it.
    let arrived = before.is_some() && new_in.iter().any(|inbox| named == Some(inbox.as_str()));
    // Whoever archived it, also GitHub's answer to this very post: "Merged and deployed" is there to be read.
    if arrived || before.as_ref().is_some_and(|before| says_something_new(&before.card, &observation.card)) {
        store.set_archived(&id, false, now).map_err(store_error)?;
    }
    if arrived {
        store.bump(&id, now).map_err(store_error)?;
    }
    if let (Some(old), Some(own)) = (&displaced, &own) {
        let others = store.inboxes_of(old).map_err(store_error)?;
        store.leave(own, old).map_err(store_error)?;
        publish_item(&mut state, old, &others);
    }
    announce_item(&mut state, &id).map_err(store_error)?;
    let mut inboxes = state.inbox.store.inboxes_of(&id).map_err(store_error)?;
    inboxes.sort_by_key(|inbox| Some(inbox) != own.as_ref());
    if outcome != Outcome::Unchanged || !new_in.is_empty() {
        let changed = [CardChange { item: id.clone(), before: before.map(|before| before.card), new_in, now: observation.card }];
        // The card is in the inbox: a notification that fails must not make the caller post it again.
        if let Err(error) = notify_cards(&mut state, &changed) {
            tracing::warn!(item = %id, %error, "a posted card did not notify");
        }
    }
    Ok(InboxItemPostOut { id, machine: LOCAL.to_owned(), inboxes, key, created: outcome == Outcome::Created, copy: None })
}

/// Whether the caller changed the card. What GitHub says of a pull request is not the caller's news.
fn says_something_new(before: &Card, now: &Card) -> bool {
    let words = |card: &Card| {
        let mut card = card.clone();
        if card.kind == Kind::Pr {
            card.state.clear();
            card.data.clear();
        }
        card
    };
    words(before) != words(now)
}

/// What GitHub says of the pull request `url` names, as the card's state and data. None when GitHub did not answer.
fn pull_facts(inner: &Inner, url: &str) -> Result<Option<(String, Map<String, Value>)>, RpcError> {
    let Some((host, pull)) = card::pull_of_url(url) else {
        return Err(RpcError::new(ErrorKind::Invalid, format!("{url:?} is not a pull request")));
    };
    let mut pulls = inner.github.pulls(&inner.options.gh_program, account(&host), std::slice::from_ref(&pull));
    if let Some(error) = &pulls.error {
        tracing::info!(%host, %error, "GitHub did not answer for a posted pull request; it is asked again later");
    }
    match pulls.messages.remove(&pull) {
        None => Ok(None),
        Some(Some(message)) => Ok(Some(facts_of(&message))),
        Some(None) => Err(RpcError::new(ErrorKind::Invalid, format!("GitHub shows this machine no pull request at {url}")).hint("check the link, and that gh on this machine may read the repository")),
    }
}

fn facts_of(message: &Value) -> (String, Map<String, Value>) {
    let card = Card::from_message(message);
    (card.state, card.data)
}

/// Asks GitHub about the posted pull request cards, once per host, and writes what changed. A card whose pull request was merged or
/// closed archives, as one a workflow delivered does.
fn refresh_pulls(inner: &Inner) {
    let posted = match inner.state().inbox.store.posted_pulls(::inbox::POST) {
        Ok(posted) => posted,
        Err(error) => {
            tracing::warn!(%error, "cannot read the posted pull requests");
            return;
        }
    };
    let mut by_host: BTreeMap<String, Vec<(String, ItemRef)>> = BTreeMap::new();
    for item in &posted {
        if let Some((host, pull)) = pull_of(item) {
            by_host.entry(host).or_default().push((item.id.clone(), pull));
        }
    }
    for (host, cards) in by_host {
        let refs: Vec<ItemRef> = cards.iter().map(|(_, pull)| pull.clone()).collect();
        let pulls = inner.github.pulls(&inner.options.gh_program, account(&host), &refs);
        if let Some(error) = &pulls.error {
            tracing::info!(%host, %error, "GitHub did not answer for the posted pull requests; they are asked again later");
        }
        let mut state = inner.state();
        for (id, pull) in &cards {
            let Some(Some(message)) = pulls.messages.get(pull) else { continue };
            let (now_state, data) = facts_of(message);
            let store = &mut state.inbox.store;
            // Someone may have posted another card under this key while GitHub answered.
            if !store.get(id).is_ok_and(|item| pull_of(&item).is_some_and(|(_, now)| now == *pull)) {
                continue;
            }
            let written = store.set_data(id, &data).and_then(|data| Ok((data, store.confirm_state(id, &now_state, now_ms())?)));
            let announced = match written {
                Ok((Outcome::Unchanged, Outcome::Unchanged)) => Ok(()),
                Ok(_) => announce_item(&mut state, id),
                Err(error) => Err(error),
            };
            if let Err(error) = announced {
                tracing::warn!(item = %id, %error, "cannot update a posted pull request");
            }
        }
    }
}

fn item_image(state: &mut State, input: &InboxItemImageIn) -> Result<InboxItemImageOut, RpcError> {
    let (media_type, bytes) = state.inbox.store.image(&input.item).map_err(store_error)?;
    Ok(InboxItemImageOut { id: input.item.clone(), machine: LOCAL.to_owned(), media_type, base64: base64::engine::general_purpose::STANDARD.encode(bytes) })
}

/// A card that is new (`before` is None) or changed.
struct CardChange {
    item: String,
    before: Option<Card>,
    /// The inboxes that did not hold the card before. It is a new card there.
    new_in: Vec<String>,
    now: Card,
}

/// Raises a notification for the cards whose inbox says so (`FeedNotify::alerts`): one each, or one that counts them when an inbox got
/// more than `MAX_SEPARATE` at once. A card in several inboxes notifies once, for the first that asks.
fn notify_cards(state: &mut State, changes: &[CardChange]) -> Result<(), String> {
    let settings: BTreeMap<String, (String, FeedNotify)> = state.inbox.store.inboxes().map_err(|e| e.to_string())?.into_iter().map(|inbox| (inbox.id, (inbox.title, inbox.notify))).collect();
    let mut by_inbox: BTreeMap<String, Vec<&CardChange>> = BTreeMap::new();
    for change in changes {
        let inboxes = state.inbox.store.inboxes_of(&change.item).map_err(|e| e.to_string())?;
        let alerts = |inbox: &String| {
            let before = change.before.as_ref().filter(|_| !change.new_in.contains(inbox));
            settings.get(inbox).is_some_and(|(_, notify)| notify.alerts(before, &change.now))
        };
        if let Some(inbox) = inboxes.into_iter().find(alerts) {
            by_inbox.entry(inbox).or_default().push(change);
        }
    }
    for (inbox, changes) in by_inbox {
        let source = &settings[&inbox].0;
        let target = |item: Option<&str>| NotificationTarget { inbox: Some(inbox.clone()), item: item.map(str::to_owned), ..NotificationTarget::default() };
        if changes.len() > rules::MAX_SEPARATE {
            let level = if changes.iter().any(|change| change.now.level == card::Level::Error) { NotificationLevel::Error } else { NotificationLevel::Info };
            let first: Vec<&str> = changes.iter().take(rules::MAX_SEPARATE).map(|change| change.now.title.as_str()).collect();
            raise_inbox(
                state,
                NewNotification::raised(LOCAL_MACHINE, NotificationKind::Inbox, level, format!("{} new in {source}", changes.len()), Some(first.join("\n")), Some(source.clone()), target(None)),
            )?;
            continue;
        }
        for CardChange { item, now, .. } in changes {
            let level = match now.level {
                card::Level::Info => NotificationLevel::Info,
                card::Level::Success => NotificationLevel::Success,
                card::Level::Error => NotificationLevel::Error,
            };
            let body = rules::card_body(&now.body);
            raise_inbox(state, NewNotification::raised(LOCAL_MACHINE, NotificationKind::Inbox, level, &now.title, body, Some(source.clone()), target(Some(item))))?;
        }
    }
    Ok(())
}

/// Keeps a notification for the app the person used last and tells subscribers.
fn raise_inbox(state: &mut State, new: NewNotification) -> Result<(), String> {
    let new = new.delivered_to(crate::notifications::most_recent_app(state));
    let row = crate::notifications::append(state, &new).map_err(|e| e.message)?;
    // A hub that links to this machine appends its own row from this event, since only the hub's apps are the person's.
    state.hub.publish(Topic::Inbox, "inbox.notify", notify_data(&row));
    Ok(())
}

/// Tells subscribers an item changed and what the counts of its inboxes are now. Published under the state lock, like every
/// inbox event.
fn announce_item(state: &mut State, id: &str) -> Result<(), InboxError> {
    let inboxes = state.inbox.store.inboxes_of(id)?;
    publish_item(state, id, &inboxes);
    Ok(())
}

/// `inboxes` are the ones that hold the item, or held it until now.
fn publish_item(state: &mut State, id: &str, inboxes: &[String]) {
    state.hub.publish(Topic::Inbox, "inbox.item", json!({ "machine": LOCAL, "item": id, "inboxes": inboxes }));
    inboxes.iter().for_each(|inbox| publish_changed(state, inbox));
}

/// Makes the card of an ask in its session's inbox, unless it has one. A failure only logs: the ask is what matters, and the next
/// start makes the card. It raises no notification, since the ask raises its own.
pub(crate) fn add_question_card(state: &mut State, ask: &str, session: &str, question: &str) {
    if let Err(error) = try_question_card(state, ask, session, question) {
        tracing::warn!(%ask, %session, %error, "cannot make the card of an ask");
    }
}

fn try_question_card(state: &mut State, ask: &str, session: &str, question: &str) -> Result<(), InboxError> {
    let Ok(session) = state.sessions.get(session) else { return Ok(()) };
    if !session.state.holds_name() || state.inbox.store.question_card(ask)?.is_some() {
        return Ok(());
    }
    let now = now_ms();
    let inbox = state.inbox.store.ensure_session_inbox(&session.id, &session.name, now)?.id;
    let line = question.lines().map(str::trim).find(|line| !line.is_empty()).unwrap_or("A question");
    let title = crate::text::clip_words(line, MAX_POST_TITLE - 3);
    let data = Map::from_iter([("ask".to_owned(), Value::String(ask.to_owned()))]);
    let observation =
        Observation { key_kind: ::inbox::QUESTION.to_owned(), key_scope: inbox.clone(), key_id: ask.to_owned(), updated_at: 0, card: Card { title, kind: Kind::Question, data, ..Card::default() } };
    let (id, _) = state.inbox.store.upsert(&observation, now)?;
    state.inbox.store.add_member(&inbox, &id, ::inbox::QUESTION)?;
    announce_item(state, &id)
}

/// Archives the card of an ask that ended, with how it ended as the reason, and tells subscribers, so a view reads the ask again. The
/// daemon does it rather than each view, so every device shows the card gone, also when the ask was answered somewhere else (Hayden,
/// t-edmmurvj).
pub(crate) fn settle_question(state: &mut State, ask: &str, ended: &str) {
    let settled = state.inbox.store.question_card(ask).and_then(|card| {
        let Some(card) = card else { return Ok(()) };
        state.inbox.store.archive_for(&card.id, ended, now_ms())?;
        announce_item(state, &card.id)
    });
    if let Err(error) = settled {
        tracing::warn!(%ask, %error, "cannot archive the card of an ask");
    }
}

/// Deletes the card of an ask that is gone.
pub(crate) fn drop_question_card(state: &mut State, ask: &str) {
    let dropped = state.inbox.store.question_card(ask).and_then(|card| {
        let Some(card) = card else { return Ok(()) };
        let inboxes = state.inbox.store.inboxes_of(&card.id)?;
        state.inbox.store.delete_item(&card.id)?;
        publish_item(state, &card.id, &inboxes);
        Ok(())
    });
    if let Err(error) = dropped {
        tracing::warn!(%ask, %error, "cannot drop the card of an ask");
    }
}

/// Deletes the inbox of a session that holds its name no more, with the cards no other inbox holds. Call it once the session's new
/// state is saved or its record is gone.
pub(crate) fn forget_session(state: &mut State, session: &str) {
    let forgotten = state.inbox.store.delete_session_inbox(session).and_then(|removed| {
        let Some(removed) = removed else { return Ok(()) };
        state.hub.publish(Topic::Inbox, "inbox.deleted", json!({ "machine": LOCAL, "inbox": removed.inbox }));
        removed.kept.iter().try_for_each(|item| announce_item(state, item))
    });
    if let Err(error) = forgotten {
        tracing::warn!(%session, %error, "cannot delete the inbox of a session");
    }
}

/// Makes the inboxes and question cards match the sessions and asks, after a daemon that stopped between a change of one and of the other.
pub(crate) fn repair_at_start(state: &mut State) {
    let inboxes = state.inbox.store.inboxes().unwrap_or_else(|error| {
        tracing::warn!(%error, "cannot read the inboxes");
        Vec::new()
    });
    for session in inboxes.into_iter().filter_map(|inbox| inbox.session) {
        let gone = match state.sessions.get(&session) {
            Ok(found) => !found.state.holds_name(),
            Err(SessionError::NotFound(_)) => true,
            Err(_) => false,
        };
        if gone {
            forget_session(state, &session);
        }
    }
    for ask in crate::asks::waiting(state) {
        if let (Some(session), Some(first)) = (&ask.session, ask.questions.first()) {
            add_question_card(state, &ask.id, session, &first.question);
        }
    }
    let cards = state.inbox.store.question_cards().unwrap_or_else(|error| {
        tracing::warn!(%error, "cannot read the question cards");
        Vec::new()
    });
    for (item, ask) in cards {
        // An open card of an ended ask: a daemon from before cards left by themselves, or one that stopped in between. A card a person
        // moved back to the inbox looks the same, so a start archives that one again.
        let open = state.inbox.store.get(&item).is_ok_and(|card| card.archived_at.is_none());
        match crate::asks::as_json(state, &ask) {
            None if matches!(state.sessions.ask(&ask), Ok(None)) => drop_question_card(state, &ask),
            Some(row) if open && row["status"] != "pending" => settle_question(state, &ask, row["status"].as_str().unwrap_or_default()),
            _ => {}
        }
    }
}

/// Archives what is read of an inbox and answers what it archived. A question that waits for its answer stays: archiving it would
/// answer nothing, and it would wait unseen.
fn archive_read(state: &mut State, input: &InboxArchiveReadIn) -> Result<InboxArchiveReadOut, RpcError> {
    if !state.inbox.store.has_inbox(&input.inbox).map_err(store_error)? {
        return Err(no_inbox(&input.inbox));
    }
    let now = now_ms();
    let mut archived = Vec::new();
    for item in state.inbox.store.read_items(&input.inbox).map_err(store_error)? {
        if ask_of_card(state, &item.card).is_some_and(|ask| ask["status"] == "pending") {
            continue;
        }
        if state.inbox.store.set_archived(&item.id, true, now).map_err(store_error)?.changed {
            announce_item(state, &item.id).map_err(store_error)?;
            read_card_notifications(state, LOCAL_MACHINE, Read::Card(&item.id))?;
            archived.push(item.id);
        }
    }
    Ok(InboxArchiveReadOut { machine: LOCAL.to_owned(), inbox: input.inbox.clone(), archived })
}

fn seen(state: &mut State, input: &InboxSeenIn) -> Result<InboxSeenOut, RpcError> {
    if !state.inbox.store.has_inbox(&input.inbox).map_err(store_error)? {
        return Err(no_inbox(&input.inbox));
    }
    let up_to = input.up_to.unwrap_or_else(now_ms);
    let changed = state.inbox.store.mark_inbox(&input.inbox, up_to).map_err(store_error)?;
    changed.iter().for_each(|inbox| publish_changed(state, inbox));
    read_card_notifications(state, LOCAL_MACHINE, Read::Inbox(&input.inbox))?;
    let counts = state.inbox.store.counts(&input.inbox).map_err(store_error)?;
    Ok(InboxSeenOut { machine: LOCAL.to_owned(), inbox: input.inbox.clone(), unread: counts.unread, open: counts.open })
}

fn mark(state: &mut State, input: &InboxItemMarkIn) -> Result<InboxItemMarkOut, RpcError> {
    let inboxes = state.inbox.store.mark_item(&input.item, input.read, input.up_to).map_err(store_error)?;
    if !inboxes.is_empty() {
        announce_item(state, &input.item).map_err(store_error)?;
    }
    let unread = state.inbox.store.is_unread(&input.item).map_err(store_error)?;
    let mut cleared = Vec::new();
    if input.read {
        for inbox in &inboxes {
            if state.inbox.store.counts(inbox).map_err(store_error)?.unread == 0 {
                cleared.push(inbox.clone());
            }
        }
        read_marked_notifications(state, LOCAL_MACHINE, &input.item, unread, &cleared)?;
    }
    Ok(InboxItemMarkOut { id: input.item.clone(), machine: LOCAL.to_owned(), unread, inboxes, cleared })
}

/// What someone read.
#[derive(Clone, Copy)]
pub(crate) enum Read<'a> {
    Inbox(&'a str),
    Card(&'a str),
}

/// The notifications that a read of one card answers: its own, unless it changed after what the reader saw, and those of each inbox it
/// left with nothing unread, such as "4 new in Pull requests", which name no card.
pub(crate) fn read_marked_notifications(state: &mut State, machine: &str, item: &str, unread: bool, cleared: &[String]) -> Result<(), RpcError> {
    if !unread {
        read_card_notifications(state, machine, Read::Card(item))?;
    }
    cleared.iter().try_for_each(|inbox| read_card_notifications(state, machine, Read::Inbox(inbox)))
}

/// Whoever saw a card, or its inbox, saw what its notifications said.
pub(crate) fn read_card_notifications(state: &mut State, machine: &str, read: Read) -> Result<(), RpcError> {
    let (inbox, item) = match read {
        Read::Inbox(inbox) => (Some(inbox.to_owned()), None),
        Read::Card(item) => (None, Some(item.to_owned())),
    };
    let target = NotificationTarget { inbox, item, ..NotificationTarget::default() };
    crate::notifications::mark_read(state, ReadWhich::Target { machine, target: &target }).map(drop)
}

fn refresh(inner: &Arc<Inner>, input: &WorkflowRefreshIn) -> Result<WorkflowRefreshOut, RpcError> {
    let mut state = inner.state();
    let inbox = &mut state.inbox;
    let wanted: Vec<String> = match (&input.workflow, &input.inbox) {
        (Some(id), _) => {
            let id = own_id(id);
            let workflow = inbox.workflows.get(id).ok_or_else(|| no_workflow(inner, id))?;
            sources_of(inbox, workflow, None)
        }
        (None, Some(address)) => {
            let address = own_id(address);
            if !inbox.has_inbox(address) {
                return Err(no_inbox(address));
            }
            inbox.workflows.values().flat_map(|workflow| sources_of(inbox, workflow, Some(address))).collect()
        }
        (None, None) => inbox.workflows.values().flat_map(|workflow| sources_of(inbox, workflow, None)).collect(),
    };
    for address in &wanted {
        if let Some(status) = inbox.sources.get_mut(address) {
            status.force = true;
            status.refresh = true;
        }
    }
    drop(state);
    wake(inner);
    Ok(WorkflowRefreshOut { machine: LOCAL.to_owned(), sources: wanted })
}

/// The addresses of a workflow's polled sources: the source nodes wired to a deliver node whose inbox exists, narrowed to those
/// feeding `inbox` when given.
fn sources_of(inbox_state: &InboxState, workflow: &Workflow, inbox: Option<&str>) -> Vec<String> {
    workflow
        .nodes
        .iter()
        .filter(|node| matches!(node.kind, NodeKind::Source(_)))
        .filter(|node| {
            let fed: Vec<String> = inbox_state.deliveries(workflow, &node.id).unwrap_or_default().into_iter().filter_map(|(_, inbox)| inbox).collect();
            let notifies = inbox.is_none() && (!workflow.notifies_of(&node.id).is_empty() || !workflow.starts_of(&node.id).is_empty());
            notifies || (!fed.is_empty() && inbox.is_none_or(|wanted| fed.iter().any(|target| target == wanted)))
        })
        .map(|node| workflow.address(&node.id))
        .collect()
}

// ---- workflow files ----------------------------------------------------------

/// A folder the loader reads workflow files from: a plugin's `workflows/`, whose ids are `<plugin>:<stem>`.
#[derive(Clone, PartialEq, Eq)]
struct Folder {
    plugin: String,
    path: PathBuf,
    writable: bool,
}

/// Each plugin's `workflows/`.
fn folders(inner: &Inner) -> Vec<Folder> {
    plugins::workflow_folders(inner).into_iter().map(|folder| Folder { plugin: folder.plugin, path: folder.folder, writable: folder.writable }).collect()
}

fn shown_path(folder: &Folder, stem: &str) -> String {
    folder.path.join(format!("{stem}.{WORKFLOW_EXTENSION}")).display().to_string()
}

/// A workflow file the loader found: its id, where it is, and its text or why it does not read.
struct Found {
    id: String,
    file: WorkflowFile,
    text: std::io::Result<String>,
}

fn read_folder(folder: &Folder) -> Vec<Found> {
    let mut found = Vec::new();
    for entry in std::fs::read_dir(&folder.path).into_iter().flatten().flatten() {
        let path = entry.path();
        let name = entry.file_name().to_string_lossy().into_owned();
        if name.starts_with('.') || path.extension().is_none_or(|ext| ext != WORKFLOW_EXTENSION) || path.is_dir() {
            continue;
        }
        let Some(stem) = path.file_stem().map(|s| s.to_string_lossy().into_owned()) else { continue };
        let id = format!("{}:{stem}", folder.plugin);
        let shown = shown_path(folder, &stem);
        found.push(Found { id, file: WorkflowFile { path: path.clone(), shown, plugin: Some(folder.plugin.clone()), writable: folder.writable }, text: std::fs::read_to_string(&path) });
    }
    found.sort_by(|a, b| a.id.cmp(&b.id));
    found
}

/// Reads every workflow file again and applies what changed: a good file replaces its workflow, a bad one keeps the last good version
/// and gets an `.error` file in the data home (`error_file`) and a problem on its plugin, and a file that is gone takes its workflow
/// away.
fn reload(inner: &Arc<Inner>) {
    let _one_at_a_time = lock(&inner.inbox.reloading);
    let mut present: Vec<Found> = Vec::new();
    let mut clashes: Vec<(String, String, String)> = Vec::new();
    for folder in folders(inner) {
        for found in read_folder(&folder) {
            match present.iter().find(|held| held.id == found.id) {
                Some(held) => {
                    if let Some(plugin) = &found.file.plugin {
                        clashes.push((plugin.clone(), Piece::Workflow(&found.id).job(), format!("{} is not loaded: {} holds the id {}", found.file.shown, held.file.shown, found.id)));
                    }
                }
                None => present.push(found),
            }
        }
    }

    for found in &present {
        let stem = &found.id;
        let text = match &found.text {
            Ok(text) => text.clone(),
            Err(e) => {
                refuse(inner, stem, &format!("cannot read {}: {e}", found.file.shown), None);
                continue;
            }
        };
        let read = read_key(inner, found.file.plugin.as_deref(), &text);
        if inner.state().inbox.read_text.get(stem) == Some(&read) {
            continue;
        }
        match check_workflow(stem, &text).map_err(FillError::from).and_then(|workflow| crate::plugin_bindings::fill_inputs(inner, found.file.plugin.as_deref(), workflow)) {
            Ok(workflow) => accept(inner, workflow, read),
            Err(FillError { input, message }) => {
                refuse(inner, stem, &format!("{}: {message}", found.file.shown), Some(read));
                if let Some(input) = input {
                    inner.state().inbox.input_errors.insert(stem.to_owned(), input);
                }
            }
        }
    }

    let gone: Vec<String> = {
        let mut state = inner.state();
        *state.inbox.files = present.iter().map(|found| (found.id.clone(), found.file.clone())).collect();
        let known = state.inbox.read_text.keys().chain(state.inbox.workflows.keys()).chain(state.inbox.errors.keys());
        let mut gone: Vec<String> = known.filter(|id| !present.iter().any(|found| found.id == **id)).cloned().collect();
        gone.sort();
        gone.dedup();
        gone
    };
    for stem in gone {
        remove(inner, &stem);
    }

    let mut problems = clashes;
    let mut input_problems = Vec::new();
    {
        let state = inner.state();
        for (id, error) in &state.inbox.errors {
            let Some(plugin) = state.inbox.files.get(id).and_then(|file| file.plugin.clone()) else { continue };
            match state.inbox.input_errors.get(id) {
                Some(input) => input_problems.push((plugin, format!("{INPUT_PIECE}{input}"), error.clone())),
                None => problems.push((plugin, Piece::Workflow(id).job(), error.clone())),
            }
        }
    }
    plugins::set_piece_problems(inner, "workflow:", problems);
    plugins::set_piece_problems(inner, INPUT_PIECE, input_problems);
}

/// Reads every workflow file again now; one that reads as before is skipped (`read_key`).
pub(crate) fn reread(inner: &Arc<Inner>) {
    reload(inner);
}

/// What `read_text` keeps of a file, so a reload that would read it the same way skips it: its text, and for a workflow that takes a
/// schedule from its plugin's inputs, those inputs as this machine has them, so a new value reads the file again.
fn read_key(inner: &Inner, plugin: Option<&str>, text: &str) -> String {
    if !text.contains(::inbox::cron::INPUT_REF) {
        return text.to_owned();
    }
    format!("{text}\0{}", plugin.map(|plugin| crate::plugin_bindings::input_signature(inner, plugin)).unwrap_or_default())
}

/// A workflow text in full: it parses, its wires make a graph, and every script compiles. The poller compiles the scripts again for its
/// own thread; this makes sure a bad one never gets that far.
fn check_workflow(id: &str, text: &str) -> Result<Workflow, String> {
    let workflow = workflow::parse(id, text)?;
    route::compile(&workflow)?;
    Ok(workflow)
}

/// In the data home, not beside the workflow: the workflow folder can be read-only or synced to other machines, whose own reads may differ.
/// A plugin's `<plugin>:<stem>` is `<plugin>--<stem>.error`, because `:` is not valid in a Windows file name.
fn error_file(inner: &Inner, stem: &str) -> PathBuf {
    inner.options.paths.data_home.join(DIR).join(format!("{}.error", stem.replace(':', "--")))
}

fn accept(inner: &Arc<Inner>, workflow: Workflow, text: String) {
    let _ = std::fs::remove_file(error_file(inner, &workflow.id));
    let id = workflow.id.clone();
    let scripts: Vec<String> = workflow.scripts().map(|(node, _)| node.id.clone()).collect();
    let notifies: Vec<String> = workflow.nodes.iter().filter(|node| matches!(node.kind, NodeKind::Notify(_))).map(|node| node.id.clone()).collect();
    let starts: Vec<String> = workflow.nodes.iter().filter(|node| matches!(node.kind, NodeKind::Start(_))).map(|node| node.id.clone()).collect();
    {
        let mut state = inner.state();
        *state.inbox.generations.entry(id.clone()).or_default() += 1;
        state.inbox.scripts.retain(|address, _| !address.starts_with(&format!("{id}/")) || scripts.iter().any(|node| *address == format!("{id}/{node}")));
        state.inbox.notify_errors.retain(|address, _| !address.starts_with(&format!("{id}/")) || notifies.iter().any(|node| *address == format!("{id}/{node}")));
        state.inbox.start_errors.retain(|address, _| !address.starts_with(&format!("{id}/")) || starts.iter().any(|node| *address == format!("{id}/{node}")));
        if let Err(e) = state.inbox.store.kv_retain_nodes(&id, &scripts) {
            tracing::warn!(error = %e, workflow = %id, "cannot drop the kv rows of script nodes that left a workflow");
        }
        state.inbox.errors.remove(&id);
        state.inbox.read_text.insert(id.clone(), text);
        state.inbox.workflows.insert(id.clone(), workflow);
        sync_sources(&mut state.inbox);
        state.hub.publish(Topic::Inbox, "workflow.changed", json!({ "machine": LOCAL, "workflow": id, "error": null }));
    }
    wake(inner);
}

/// A workflow file that does not read: the last good version stays in force, and the reason goes beside the file and to subscribers.
fn refuse(inner: &Arc<Inner>, stem: &str, error: &str, text: Option<String>) {
    tracing::warn!(workflow = stem, %error, "workflow not applied");
    let file = error_file(inner, stem);
    let written = file.parent().map_or(Ok(()), std::fs::create_dir_all).and_then(|()| std::fs::write(&file, format!("{error}\n")));
    if let Err(e) = written {
        tracing::warn!(error = %e, workflow = stem, "cannot write the workflow's error file");
    }
    let mut state = inner.state();
    state.inbox.errors.insert(stem.to_owned(), error.to_owned());
    state.inbox.input_errors.remove(stem);
    if let Some(text) = text {
        state.inbox.read_text.insert(stem.to_owned(), text);
    }
    let file = state.inbox.files.get(stem).map_or_else(|| format!("{DIR}/{stem}.{WORKFLOW_EXTENSION}"), |file| file.shown.clone());
    state.hub.publish(Topic::Config, "config.invalid", json!({ "file": file, "error": error }));
    state.hub.publish(Topic::Inbox, "workflow.changed", json!({ "machine": LOCAL, "workflow": stem, "error": error }));
}

/// A workflow file that is gone: its items stay in their inboxes, which just get no more updates from it.
fn remove(inner: &Arc<Inner>, stem: &str) {
    let _ = std::fs::remove_file(error_file(inner, stem));
    let mut state = inner.state();
    if let Err(e) = state.inbox.store.kv_retain_nodes(stem, &[]) {
        tracing::warn!(error = %e, workflow = stem, "cannot drop the kv rows of a removed workflow");
    }
    forget(&mut state, stem);
}

/// Takes a workflow out of memory, so it has no sources to poll, and tells subscribers. Its rows stay.
fn forget(state: &mut State, stem: &str) {
    state.inbox.workflows.remove(stem);
    state.inbox.errors.remove(stem);
    state.inbox.read_text.remove(stem);
    state.inbox.generations.remove(stem);
    state.inbox.scripts.retain(|address, _| !address.starts_with(&format!("{stem}/")));
    state.inbox.notify_errors.retain(|address, _| !address.starts_with(&format!("{stem}/")));
    state.inbox.start_errors.retain(|address, _| !address.starts_with(&format!("{stem}/")));
    sync_sources(&mut state.inbox);
    state.hub.publish(Topic::Inbox, "workflow.changed", json!({ "machine": LOCAL, "workflow": stem, "error": null }));
}

// ---- workflow ops ------------------------------------------------------------

/// Where workflow `id` is, or where a new one goes: the file the loader read it from, else the plugin's `workflows/` for
/// `<plugin>:<stem>`. None for a bare id and for a plugin that offers no workflow folder. Never call it with the state locked.
fn locate(inner: &Inner, id: &str) -> Option<WorkflowFile> {
    if let Some(file) = inner.state().inbox.files.get(id) {
        return Some(file.clone());
    }
    let (plugin, stem) = id.split_once(':')?;
    folders(inner).into_iter().find(|folder| folder.plugin == plugin).map(|folder| WorkflowFile {
        path: folder.path.join(format!("{stem}.{WORKFLOW_EXTENSION}")),
        shown: shown_path(&folder, stem),
        plugin: Some(folder.plugin),
        writable: folder.writable,
    })
}

/// The file of a workflow an op may change.
fn writable_file(inner: &Inner, id: &str) -> Result<WorkflowFile, RpcError> {
    let file = locate(inner, id).ok_or_else(|| no_workflow(inner, id))?;
    if !file.writable {
        let plugin = file.plugin.as_deref().unwrap_or("another collection");
        return Err(RpcError::new(
            ErrorKind::Invalid,
            format!("workflow {id} belongs to plugin {plugin}, which ktrlr does not edit: it is installed, in another collection or at an outside path; nothing changed"),
        )
        .hint("copy it into one of your plugins (ktrl plugin copy workflow), change the plugin's inputs, or edit the file in the plugin's own folder"));
    }
    Ok(file)
}

fn invalid_workflow(error: impl Into<String>) -> RpcError {
    RpcError::new(ErrorKind::Invalid, error).hint("workflow.get shows a workflow's file; the docs list the node types")
}

fn no_workflow(inner: &Inner, id: &str) -> RpcError {
    let hint = crate::default_migrate::moved_hint(inner, "workflow", id).unwrap_or_else(|| "workflow.list shows the workflows".to_owned());
    RpcError::new(ErrorKind::NotFound, format!("no workflow {id:?}")).hint(hint)
}

fn read_workflow_file(inner: &Inner, id: &str, path: &Path) -> Result<String, RpcError> {
    std::fs::read_to_string(path)
        .map_err(|e| if e.kind() == std::io::ErrorKind::NotFound { no_workflow(inner, id) } else { RpcError::new(ErrorKind::Unavailable, format!("cannot read the workflow file: {e}")) })
}

fn from_json<T: serde::de::DeserializeOwned>(value: Value) -> Result<T, RpcError> {
    serde_json::from_value(value).map_err(|e| {
        tracing::error!(error = %e, "workflow graph does not fit its op shape");
        RpcError::new(ErrorKind::Internal, "internal error")
    })
}

/// The ids of the workflows read from `plugin`'s `workflows/` folder.
pub(crate) fn plugin_workflow_ids(state: &State, plugin: &str) -> Vec<String> {
    state.inbox.files.iter().filter(|(_, file)| file.plugin.as_deref() == Some(plugin)).map(|(id, _)| id.clone()).collect()
}

fn workflow_list(inner: &Inner, state: &mut State, _: &WorkflowListIn) -> Result<WorkflowListOut, RpcError> {
    let tags: BTreeMap<String, Vec<String>> =
        state.sessions.tagged(ItemKind::Workflow).map_err(store_error)?.into_iter().filter(|(machine, _, _)| machine == LOCAL_MACHINE).map(|(_, id, tags)| (id, tags)).collect();
    let tags_of = |id: &str| tags.get(id).cloned().unwrap_or_default();
    let inbox = &state.inbox;
    let mut workflows: Vec<WorkflowRow> = inbox
        .workflows
        .values()
        .map(|workflow| {
            let piece = Piece::Workflow(&workflow.id);
            let job = plugins::job_state(inner, piece);
            WorkflowRow {
                id: workflow.id.clone(),
                machine: LOCAL.to_owned(),
                title: workflow.name.clone(),
                error: inbox.errors.get(&workflow.id).cloned(),
                job: piece.job(),
                on: job.on,
                new: job.new,
                stopped: job.stopped(),
                tags: tags_of(&workflow.id),
            }
        })
        .collect();
    // A file that never read has no workflow; it still shows with its error.
    workflows.extend(inbox.errors.iter().filter(|(id, _)| !inbox.workflows.contains_key(*id)).map(|(id, error)| WorkflowRow {
        id: id.clone(),
        machine: LOCAL.to_owned(),
        title: id.clone(),
        error: Some(error.clone()),
        job: Piece::Workflow(id).job(),
        on: false,
        new: false,
        stopped: None,
        tags: tags_of(id),
    }));
    workflows.sort_by(|a, b| a.id.cmp(&b.id));

    let now = (inner.options.clock)();
    let mut sources = Vec::new();
    for workflow in inbox.workflows.values() {
        for node in &workflow.nodes {
            let address = workflow.address(&node.id);
            let next = match &node.kind {
                NodeKind::Source(Source::Cron(cron)) => cron.cron.as_ref().map(|cron| cron.upcoming(&now, ktrlr_kernel::cron::NEXT_TIMES)).unwrap_or_default(),
                _ => Vec::new(),
            };
            let runs_now = matches!(node.kind, NodeKind::Start(_)) && !cron_feeds(workflow, &node.id).is_empty();
            let (kind, last_poll_at, error) = match &node.kind {
                NodeKind::Deliver(deliver) => ("deliver".to_owned(), None, inbox.deliver_error(&workflow.id, deliver)),
                NodeKind::Notify(_) => ("notify".to_owned(), None, inbox.notify_errors.get(&address).cloned()),
                NodeKind::Start(start) => (start.type_name().to_owned(), None, inbox.start_errors.get(&address).cloned()),
                NodeKind::Script(_) => {
                    let status = inbox.scripts.get(&address);
                    ("script".to_owned(), status.and_then(|s| s.last_run_at), status.and_then(|s| s.error.clone()))
                }
                NodeKind::Source(source) => {
                    let status = inbox.sources.get(&address);
                    (source.type_name().to_owned(), status.and_then(|s| s.last_poll_at), status.and_then(|s| s.error.clone()))
                }
            };
            sources.push(SourceRow {
                id: address,
                machine: LOCAL.to_owned(),
                workflow: workflow.id.clone(),
                node: node.id.clone(),
                kind,
                last_poll_at,
                error,
                next: next.iter().map(|at| ktrlr_kernel::Timestamp(at.timestamp().as_second().saturating_mul(1_000_000_000))).collect(),
                runs_now,
            });
        }
    }
    Ok(WorkflowListOut { workflows, sources, machines: Vec::new() })
}

/// The cron sources that feed `node`, by node id.
fn cron_feeds<'a>(workflow: &'a Workflow, node: &str) -> Vec<(&'a str, &'a CronSource)> {
    workflow
        .nodes
        .iter()
        .filter_map(|source| match &source.kind {
            NodeKind::Source(Source::Cron(cron)) => Some((source.id.as_str(), cron)),
            _ => None,
        })
        .filter(|(source, _)| workflow.starts_of(source).iter().any(|(start, _)| start.id == node))
        .collect()
}

/// Run now: the cron sources that feed the node make their message for this minute, the scripts route it as a poll would (their
/// `kv` writes kept in an overlay, as a preview's are), and the node starts what reaches it.
fn run_now(inner: &Arc<Inner>, input: &WorkflowRunIn) -> Result<WorkflowRunOut, RpcError> {
    let id = own_id(&input.workflow);
    let workflow = inner.state().inbox.workflows.get(id).cloned().ok_or_else(|| no_workflow(inner, id))?;
    let node = workflow.node(&input.node).ok_or_else(|| RpcError::new(ErrorKind::NotFound, format!("workflow {id} has no node {:?}", input.node)).hint("workflow.get shows its nodes"))?;
    let NodeKind::Start(start) = &node.kind else {
        return Err(RpcError::new(ErrorKind::Invalid, format!("node {:?} is not a chat, session or task node, and only those run now", input.node)));
    };
    let feeds = cron_feeds(&workflow, &node.id);
    if feeds.is_empty() {
        return Err(RpcError::new(ErrorKind::Invalid, format!("no cron source feeds node {:?}", input.node)).hint("workflow.refresh polls the workflow's other sources"));
    }
    let now = (inner.options.clock)();
    let minute = now.timestamp().as_second().div_euclid(60) * 60;
    let due = jiff::Timestamp::from_second(minute).map_err(|e| RpcError::new(ErrorKind::Internal, e.to_string()))?.to_zoned_datetime(now.time_zone().clone());
    let sources: BTreeMap<String, Vec<Value>> = feeds.iter().map(|(source, cron)| ((*source).to_owned(), vec![cron.message_at(source, &due)])).collect();
    let runtime = route::compile(&workflow).map_err(invalid_workflow)?;
    let (overlay, kv) = OverlayKv::over(Rc::new(RefCell::new(StoreKv { inner: inner.clone(), workflow: workflow.id.clone() })));
    let run = route::run(&workflow, &runtime, &sources, &kv, &mut |writes| overlay.borrow_mut().apply(writes));
    let reached = run.started.get(&node.id).into_iter().flatten().find_map(|message| rules::occurrence(message).map(|(item, _)| (item, message.clone())));
    let Some((item, message)) = reached else {
        return Err(RpcError::new(ErrorKind::Invalid, format!("the cron's message for {} did not reach node {:?}: a script dropped it", ktrlr_kernel::cron::clock_text(&due), input.node))
            .hint("workflow.preview shows where it stops"));
    };
    let pending = crate::workflow_starts::Pending {
        workflow_id: workflow.id.clone(),
        workflow_name: workflow.name.clone(),
        node: node.id.clone(),
        start: start.clone(),
        messages: vec![(item, message)],
        skip_at_cap: false,
    };
    let (made, run_id) = crate::workflow_starts::run_now(inner, &pending)?;
    let (session, task) = match made {
        crate::workflow_starts::Made::Session(session) => (Some(session), None),
        crate::workflow_starts::Made::Task(task) => (None, Some(task)),
    };
    Ok(WorkflowRunOut { machine: LOCAL.to_owned(), workflow: workflow.id.clone(), node: node.id.clone(), session, task, run_id })
}

/// Switches a workflow that an op makes on here, then runs `write`, which makes its file. In the other order the loader can publish
/// `workflow.changed` first, and a client that lists at once would show the workflow as off until the switch's own event.
fn write_switched_on(inner: &Arc<Inner>, id: &str, write: impl FnOnce() -> Result<(), RpcError>) -> Result<(), RpcError> {
    let switched_on = plugins::made_here(inner, &[Piece::Workflow(id)]);
    write().inspect_err(|_| plugins::forget_jobs(inner, |job| switched_on.iter().any(|made| made == job)))
}

fn workflow_create(inner: &Arc<Inner>, input: &WorkflowCreateIn) -> Result<WorkflowCreateOut, RpcError> {
    let title = input.title.trim();
    let target = crate::plugin_move::create_target(inner, input.plugin.as_deref())?;
    let folder = target.folder.join(plugins::PLUGIN_WORKFLOWS);
    let qualified = |stem: &str| format!("{}:{stem}", target.name);
    std::fs::create_dir_all(&folder).map_err(|e| RpcError::new(ErrorKind::Unavailable, format!("cannot make the workflow folder: {e}")))?;
    let text = graph::to_text(&json!({ "name": title, "nodes": [] })).map_err(invalid_workflow)?;
    let path_of = |stem: &str| folder.join(format!("{stem}.{WORKFLOW_EXTENSION}"));
    let mut stem = ::inbox::new_workflow_id();
    // Ids are random, so one retry is plenty.
    if path_of(&stem).exists() {
        stem = ::inbox::new_workflow_id();
    }
    let id = qualified(&stem);
    write_switched_on(inner, &id, || {
        // `create_new` makes a clash with a hand-named file an error instead of an overwrite.
        let written = std::fs::OpenOptions::new().write(true).create_new(true).open(path_of(&stem)).and_then(|mut file| std::io::Write::write_all(&mut file, text.as_bytes()));
        written.map_err(|e| RpcError::new(ErrorKind::Unavailable, format!("cannot write the workflow file: {e}")))
    })?;
    reload(inner);
    Ok(WorkflowCreateOut { id, machine: LOCAL.to_owned(), title: title.to_owned() })
}

fn workflow_delete(inner: &Arc<Inner>, input: &WorkflowDeleteIn) -> Result<WorkflowDeleteOut, RpcError> {
    let id = own_id(&input.workflow);
    if !workflow::valid_id(id) {
        return Err(no_workflow(inner, id));
    }
    let file = writable_file(inner, id)?;
    match std::fs::remove_file(&file.path) {
        Ok(()) => {}
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Err(no_workflow(inner, id)),
        Err(e) => {
            return Err(RpcError::new(ErrorKind::Unavailable, format!("cannot delete the workflow file: {e}")));
        }
    }
    reload(inner);
    let job = Piece::Workflow(id).job();
    plugins::forget_jobs(inner, |switched| switched == job);
    {
        let mut state = inner.state();
        state.sessions.set_item_tags((LOCAL_MACHINE, ItemKind::Workflow, id), &[]).map_err(store_error)?;
        state.hub.publish(Topic::Tags, "tag.changed", json!({ "kind": "workflow", "id": id, "tags": Vec::<String>::new() }));
    }
    Ok(WorkflowDeleteOut { id: id.to_owned(), machine: LOCAL.to_owned() })
}

fn workflow_rename(inner: &Arc<Inner>, input: &WorkflowRenameIn) -> Result<WorkflowCreateOut, RpcError> {
    let id = own_id(&input.workflow);
    if !workflow::valid_id(id) {
        return Err(no_workflow(inner, id));
    }
    let title = input.title.trim();
    let path = writable_file(inner, id)?.path;
    let text = read_workflow_file(inner, id, &path)?;
    let renamed = graph::rename_text(&text, title).map_err(invalid_workflow)?;
    write_workflow_file(&path, &renamed)?;
    reload(inner);
    Ok(WorkflowCreateOut { id: id.to_owned(), machine: LOCAL.to_owned(), title: title.to_owned() })
}

/// The machines a workflow's start nodes start sessions on, this one included: where its live sessions can be.
pub(crate) fn start_machines(inner: &Inner, id: &str) -> BTreeSet<String> {
    let state = inner.state();
    let starts = state.inbox.workflows.get(id).into_iter().flat_map(|workflow| workflow.nodes.iter());
    let mut machines: BTreeSet<String> = starts
        .filter_map(|node| match &node.kind {
            NodeKind::Start(start) => start.machine().map(str::to_owned),
            _ => None,
        })
        .collect();
    machines.insert(LOCAL.to_owned());
    machines
}

/// Changes a workflow's id from `from` to `to` (`piece.rename`): moves its rows in `inbox.db` and `sessions.db`, then its file.
/// The caller has checked the ids and that no session of the workflow is live.
///
/// The reload guard is held throughout: a reload that saw the old file gone before the rows moved would delete its `kv` rows.
/// The old id leaves memory under the same state lock as the row move, so a poll of the old id still in flight finds no source
/// when it settles and writes nothing under the old id.
///
/// With `text`, the new file holds it instead of the old file's bytes: `plugin.move` rewrites references as it moves the file into
/// another plugin's folder.
pub(crate) fn rename_workflow_id(inner: &Arc<Inner>, from: &str, to: &str, text: Option<&str>) -> Result<(), RpcError> {
    {
        let _no_reload = lock(&inner.inbox.reloading);
        let from_file = writable_file(inner, from)?.path;
        let to_file = writable_file(inner, to)?.path;
        if !from_file.is_file() {
            return Err(no_workflow(inner, from));
        }
        if to_file.exists() {
            return Err(RpcError::new(ErrorKind::Invalid, format!("workflow {to:?} already exists")).hint("pick another id"));
        }
        let mut state = inner.state();
        move_workflow_rows(&mut state, from, to)?;
        if let Err(e) = place_file(&from_file, &to_file, text) {
            undo_inbox_rename(&mut state, to, from);
            if let Err(undo) = state.sessions.rename_workflow(LOCAL_MACHINE, to, from, crate::workflow_starts::NODE_PROP) {
                tracing::error!(error = %undo, from, to, "cannot move a workflow's session rows back after its file did not move");
            }
            return Err(RpcError::new(ErrorKind::Unavailable, format!("cannot rename the workflow file: {e}")).hint("nothing changed"));
        }
        let _ = std::fs::remove_file(error_file(inner, from));
        forget_renamed(&mut state, from, to);
    }
    reload(inner);
    Ok(())
}

/// Writes `text` as workflow `to` and removes `from`'s file, which no folder the loader reads holds (the old loose-workflow folder),
/// moving the rows with it.
pub(crate) fn move_workflow_file(inner: &Arc<Inner>, (from, from_file): (&str, &Path), to: &str, text: &str) -> Result<(), RpcError> {
    {
        let _no_reload = lock(&inner.inbox.reloading);
        let to_file = writable_file(inner, to)?.path;
        if to_file.exists() {
            return Err(RpcError::new(ErrorKind::Invalid, format!("workflow {to:?} already exists")));
        }
        let mut state = inner.state();
        move_workflow_rows(&mut state, from, to)?;
        if let Err(e) = place_file(from_file, &to_file, Some(text)) {
            undo_inbox_rename(&mut state, to, from);
            if let Err(undo) = state.sessions.rename_workflow(LOCAL_MACHINE, to, from, crate::workflow_starts::NODE_PROP) {
                tracing::error!(error = %undo, from, to, "cannot move a workflow's session rows back after its file did not move");
            }
            return Err(RpcError::new(ErrorKind::Unavailable, format!("cannot move the workflow file: {e}")).hint("nothing changed"));
        }
        let _ = std::fs::remove_file(error_file(inner, from));
        forget_renamed(&mut state, from, to);
    }
    reload(inner);
    Ok(())
}

/// Moves a workflow's rows in `inbox.db` and `sessions.db` from `from` to `to` and drops `from` from memory, without touching
/// any file. The caller moves the file and reloads. An id with no rows in either store changes nothing.
///
/// The drop-default migration uses it for a workflow whose file stays where it is but whose id changes. The reload guard is held
/// for the same reason as in `rename_workflow_id`.
pub(crate) fn rename_workflow_rows(inner: &Arc<Inner>, from: &str, to: &str) -> Result<(), RpcError> {
    let _no_reload = lock(&inner.inbox.reloading);
    let mut state = inner.state();
    if move_workflow_rows(&mut state, from, to)? > 0 {
        forget_renamed(&mut state, from, to);
    }
    Ok(())
}

/// Returns how many rows moved. A session store failure moves the inbox rows back.
fn move_workflow_rows(state: &mut State, from: &str, to: &str) -> Result<usize, RpcError> {
    let inbox_moved = state.inbox.store.rename_workflow(from, to).map_err(|e| RpcError::new(ErrorKind::Invalid, e.to_string()))?;
    match state.sessions.rename_workflow(LOCAL_MACHINE, from, to, crate::workflow_starts::NODE_PROP) {
        Ok(session_moved) => Ok(inbox_moved + session_moved),
        Err(e) => {
            undo_inbox_rename(state, to, from);
            Err(store_error(e))
        }
    }
}

fn forget_renamed(state: &mut State, from: &str, to: &str) {
    forget(state, from);
    for (id, tags) in [(from, Vec::new()), (to, state.sessions.item_tags((LOCAL_MACHINE, ItemKind::Workflow, to)).unwrap_or_default())] {
        state.hub.publish(Topic::Tags, "tag.changed", json!({ "kind": "workflow", "id": id, "tags": tags }));
    }
}

/// Moves the file, or writes `text` at `to` and then removes `from`.
fn place_file(from: &Path, to: &Path, text: Option<&str>) -> std::io::Result<()> {
    if let Some(folder) = to.parent() {
        std::fs::create_dir_all(folder)?;
    }
    let Some(text) = text else { return std::fs::rename(from, to) };
    crate::paths::write_atomic(to, text)?;
    std::fs::remove_file(from).inspect_err(|_| {
        let _ = std::fs::remove_file(to);
    })
}

/// A workflow's file as it is on disk, and its plugin: what `plugin.move` and `plugin.copy` start from.
pub(crate) fn workflow_text(inner: &Inner, id: &str) -> Result<(String, Option<String>), RpcError> {
    let file = locate(inner, id).ok_or_else(|| no_workflow(inner, id))?;
    let text = read_workflow_file(inner, id, &file.path)?;
    Ok((text, file.plugin))
}

/// Refuses a workflow id whose file ops may not write: another collection's, or a plugin that does not load here.
pub(crate) fn check_writable(inner: &Inner, id: &str) -> Result<(), RpcError> {
    writable_file(inner, id).map(|_| ())
}

/// Parses `text` as workflow `id`, for a caller about to write it.
pub(crate) fn parse_workflow(id: &str, text: &str) -> Result<Workflow, RpcError> {
    check_workflow(id, text).map_err(invalid_workflow)
}

/// Writes a new workflow file for `plugin.copy`. It is not made here (`made_here`), so its job starts off on every machine.
pub(crate) fn write_new_workflow(inner: &Arc<Inner>, id: &str, text: &str) -> Result<(), RpcError> {
    {
        let _no_reload = lock(&inner.inbox.reloading);
        let path = writable_file(inner, id)?.path;
        if path.exists() {
            return Err(RpcError::new(ErrorKind::Invalid, format!("workflow {id:?} already exists; nothing changed")).hint("remove it first or copy into another plugin"));
        }
        make_workflow_folder(&path)?;
        write_workflow_file(&path, text)?;
    }
    reload(inner);
    Ok(())
}

/// A copy of workflow `original` named `copy` finds the original's exec and cron items (`Store::share_scope`). Written before the
/// copy's file, so its first poll already keys them that way.
pub(crate) fn share_scope(inner: &Arc<Inner>, copy: &str, original: &str) -> Result<(), RpcError> {
    inner.state().inbox.store.share_scope(copy, original).map_err(store_error)
}

pub(crate) fn forget_scope(inner: &Arc<Inner>, workflow: &str) {
    if let Err(e) = inner.state().inbox.store.forget_scope(workflow) {
        tracing::warn!(error = %e, workflow, "cannot forget a copy's item scope");
    }
}

fn undo_inbox_rename(state: &mut State, from: &str, to: &str) {
    if let Err(e) = state.inbox.store.rename_workflow(from, to) {
        tracing::error!(error = %e, from, to, "cannot move a workflow's inbox rows back after its rename failed");
    }
}

/// Writes a workflow file through a temporary name beside it, so the watcher never reads half of it.
fn write_workflow_file(path: &Path, text: &str) -> Result<(), RpcError> {
    crate::paths::write_atomic(path, text).map_err(|e| RpcError::new(ErrorKind::Unavailable, format!("cannot write the workflow file: {e}")))
}

fn make_workflow_folder(path: &Path) -> Result<(), RpcError> {
    match path.parent() {
        Some(folder) => std::fs::create_dir_all(folder).map_err(|e| RpcError::new(ErrorKind::Unavailable, format!("cannot make the workflow folder: {e}"))),
        None => Ok(()),
    }
}

fn absolute_path(path: &std::path::Path) -> String {
    std::path::absolute(path).unwrap_or_else(|_| path.to_path_buf()).to_string_lossy().into_owned()
}

fn workflow_get(inner: &Arc<Inner>, input: &WorkflowGetIn) -> Result<WorkflowGetOut, RpcError> {
    let id = own_id(&input.workflow);
    if !workflow::valid_id(id) {
        return Err(no_workflow(inner, id));
    }
    let path = locate(inner, id).ok_or_else(|| no_workflow(inner, id))?.path;
    let text = read_workflow_file(inner, id, &path)?;
    let mut error = inner.state().inbox.errors.get(id).cloned();
    let (graph, ports, cards) = match graph::from_text(id, &text) {
        Ok(graph) => {
            let parsed = workflow::parse(id, &text);
            let ports = parsed.as_ref().map(graph::ports).unwrap_or_default();
            let cards = parsed.as_ref().map(graph::cards).unwrap_or_default();
            (Some(from_json::<WorkflowGraph>(graph)?), from_json::<BTreeMap<String, NodePorts>>(ports)?, from_json::<BTreeMap<String, NodeCard>>(cards)?)
        }
        Err(parse_error) => {
            error.get_or_insert(parse_error);
            (None, BTreeMap::new(), BTreeMap::new())
        }
    };
    let node_errors = {
        let state = inner.state();
        let mut errors = BTreeMap::new();
        if let Some(workflow) = state.inbox.workflows.get(id) {
            for node in &workflow.nodes {
                let error = match &node.kind {
                    NodeKind::Deliver(deliver) => state.inbox.deliver_error(&workflow.id, deliver),
                    NodeKind::Notify(_) => state.inbox.notify_errors.get(&workflow.address(&node.id)).cloned(),
                    NodeKind::Start(_) => state.inbox.start_errors.get(&workflow.address(&node.id)).cloned(),
                    _ => None,
                };
                if let Some(error) = error {
                    errors.insert(node.id.clone(), error);
                }
            }
        }
        errors
    };
    Ok(WorkflowGetOut { id: id.to_owned(), machine: LOCAL.to_owned(), path: absolute_path(&path), text, error, graph, ports, cards, node_errors })
}

/// The inbox a new deliver node names: the machine's first inbox, else a placeholder its card flags as missing.
fn first_inbox(inner: &Inner) -> String {
    let state = inner.state();
    state.inbox.store.inboxes().ok().and_then(|inboxes| inboxes.iter().find(|inbox| inbox.session.is_none()).map(|inbox| inbox.id.clone())).unwrap_or_else(|| "in-new".to_owned())
}

fn workflow_change(inner: &Arc<Inner>, input: &WorkflowChangeIn) -> Result<WorkflowChangeOut, RpcError> {
    let id = own_id(&input.workflow);
    if !workflow::valid_id(id) {
        return Err(no_workflow(inner, id));
    }
    let path = writable_file(inner, id)?.path;
    let text = read_workflow_file(inner, id, &path)?;
    let mut graph = graph::from_text(id, &text).map_err(|e| invalid_workflow(format!("the file does not pass the checks, so fix it first: {e}")))?;
    let inbox = first_inbox(inner);
    let (mut added, mut undo, mut warnings) = (Vec::new(), Vec::new(), Vec::new());
    for (index, item) in input.changes.iter().enumerate() {
        let change = match item.clone() {
            WorkflowChangeItem::AddNode { kind, id, pos, fields, description } => graph::Change::AddNode { kind, id, pos, fields, description },
            WorkflowChangeItem::RemoveNode { id } => graph::Change::RemoveNode { id },
            WorkflowChangeItem::AddWire { from, out, to } => graph::Change::AddWire { from, out, to },
            WorkflowChangeItem::RemoveWire { from, out, to } => graph::Change::RemoveWire { from, out, to },
            WorkflowChangeItem::MoveNode { id, pos } => graph::Change::MoveNode { id, pos },
        };
        let applied = graph::apply(&mut graph, &change, &inbox).map_err(|e| invalid_workflow(format!("changes[{index}]: {e}")))?;
        added.extend(applied.added);
        // The last change is taken back first.
        undo.insert(0, applied.undo.into_iter().map(change_item).collect::<Vec<_>>());
        warnings.extend(applied.warnings);
    }
    let changed = graph::to_text(&graph).map_err(invalid_workflow)?;
    workflow_put(inner, &WorkflowPutIn { workflow: id.to_owned(), text: changed, machine: None })?;
    Ok(WorkflowChangeOut { id: id.to_owned(), machine: LOCAL.to_owned(), added, undo: undo.concat(), warnings })
}

fn change_item(change: graph::Change) -> WorkflowChangeItem {
    match change {
        graph::Change::AddNode { kind, id, pos, fields, description } => WorkflowChangeItem::AddNode { kind, id, pos, fields, description },
        graph::Change::RemoveNode { id } => WorkflowChangeItem::RemoveNode { id },
        graph::Change::AddWire { from, out, to } => WorkflowChangeItem::AddWire { from, out, to },
        graph::Change::RemoveWire { from, out, to } => WorkflowChangeItem::RemoveWire { from, out, to },
        graph::Change::MoveNode { id, pos } => WorkflowChangeItem::MoveNode { id, pos },
    }
}

fn node_types(inner: &Arc<Inner>) -> WorkflowNodeTypesOut {
    let inbox = first_inbox(inner);
    let types = graph::NODE_TYPES
        .iter()
        .map(|t| WorkflowNodeType {
            kind: t.name.to_owned(),
            label: t.label.to_owned(),
            icon: t.icon.to_owned(),
            group: t.group.to_owned(),
            about: t.about.to_owned(),
            inputs: t.inputs,
            fields: graph::default_fields(t.name, &inbox),
        })
        .collect();
    WorkflowNodeTypesOut { machine: LOCAL.to_owned(), types }
}

fn workflow_put(inner: &Arc<Inner>, input: &WorkflowPutIn) -> Result<WorkflowPutOut, RpcError> {
    let id = own_id(&input.workflow);
    let text = &input.text;
    let workflow = check_workflow(id, text).map_err(invalid_workflow)?;
    refuse_bound_ids(inner, &workflow)?;
    let path = writable_file(inner, id)?.path;
    make_workflow_folder(&path)?;
    let created = !path.exists();
    if created {
        write_switched_on(inner, id, || write_workflow_file(&path, text))?;
    } else {
        write_workflow_file(&path, text)?;
    }
    reload(inner);
    Ok(WorkflowPutOut { id: id.to_owned(), machine: LOCAL.to_owned(), created })
}

/// Refuses a deliver node that names an inbox by id when the workflow's plugin binds that inbox to a key: the file is shared by every
/// machine that loads the plugin, and only `$inbox.<key>` means the right inbox on each of them (review S3).
fn refuse_bound_ids(inner: &Inner, workflow: &Workflow) -> Result<(), RpcError> {
    let Some(plugin) = plugins::owner_of(Piece::Workflow(&workflow.id)) else { return Ok(()) };
    let state = inner.state();
    let Some(keys) = state.inbox.bound.get(&plugin) else { return Ok(()) };
    for node in &workflow.nodes {
        let NodeKind::Deliver(deliver) = &node.kind else { continue };
        if deliver.binding().is_some() {
            continue;
        }
        let (None | Some(LOCAL), id) = deliver.target() else { continue };
        if let Some((key, _)) = keys.iter().find(|(_, bound)| bound.as_str() == id) {
            return Err(invalid_workflow(format!("node {:?} names inbox {id}, which plugin {plugin} binds as {key}: write inbox: $inbox.{key}, so each machine delivers to its own", node.id)));
        }
    }
    Ok(())
}

fn preview(inner: &Arc<Inner>, input: &WorkflowPreviewIn) -> Result<WorkflowPreviewOut, RpcError> {
    let id = own_id(&input.workflow);
    let workflow =
        if let Some(text) = &input.text { check_workflow(id, text).map_err(invalid_workflow)? } else { inner.state().inbox.workflows.get(id).cloned().ok_or_else(|| no_workflow(inner, id))? };
    if let Some(unknown) = input.input.iter().flat_map(|input| input.keys()).find(|node| !matches!(workflow.node(node).map(|node| &node.kind), Some(NodeKind::Source(_)))) {
        return Err(invalid_workflow(format!("input names {unknown:?}, which is not a source node of the workflow")));
    }
    let runtime = route::compile(&workflow).map_err(invalid_workflow)?;

    let mut sources: BTreeMap<String, Vec<Value>> = BTreeMap::new();
    let mut source_errors: BTreeMap<String, String> = BTreeMap::new();
    for node in &workflow.nodes {
        let NodeKind::Source(source) = &node.kind else {
            continue;
        };
        let given = input.input.as_ref().and_then(|input| input.get(&node.id));
        let messages = match given {
            Some(messages) => messages.as_array().cloned().unwrap_or_default(),
            None => {
                let settings = format!("{source:?}");
                let cached = inner.state().inbox.snapshots.get(&workflow.address(&node.id)).filter(|(polled_with, _)| *polled_with == settings).map(|(_, messages)| messages.clone());
                match cached {
                    Some(messages) => messages,
                    // Nothing polled yet, or the unsaved text changed the source: ask once and keep the answer to this call.
                    None => match fetch(inner, &workflow.id, &node.id, source, source.interval(), Instant::now()) {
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

    let (overlay, kv) = OverlayKv::over(Rc::new(RefCell::new(StoreKv { inner: inner.clone(), workflow: workflow.id.clone() })));
    let run = route::run(&workflow, &runtime, &sources, &kv, &mut |writes| overlay.borrow_mut().apply(writes));

    let nodes = workflow
        .topological_order()
        .into_iter()
        .map(|node| {
            let report = run.reports.get(&node.id).cloned().unwrap_or_default();
            let (kind, items, deliver_error) = match &node.kind {
                NodeKind::Source(source) => (source.type_name(), Vec::new(), None),
                NodeKind::Script(_) => ("script", Vec::new(), None),
                NodeKind::Notify(_) => {
                    let ids = run.notified.get(&node.id).into_iter().flatten().filter_map(|message| message["id"].as_str().map(str::to_owned)).collect();
                    ("notify", ids, None)
                }
                NodeKind::Start(start) => {
                    let ids = run.started.get(&node.id).into_iter().flatten().filter_map(|message| message["id"].as_str().map(str::to_owned)).collect();
                    (start.type_name(), ids, None)
                }
                NodeKind::Deliver(deliver) => {
                    let mut ids: Vec<String> = run.landed.get(&node.id).into_iter().flatten().filter_map(|message| message["id"].as_str().map(str::to_owned)).collect();
                    ids.dedup();
                    ("deliver", ids, inner.state().inbox.deliver_error(&workflow.id, deliver))
                }
            };
            PreviewNode {
                id: node.id.clone(),
                kind: kind.to_owned(),
                received: report.received,
                emitted: report.emitted.into_iter().map(|port| PreviewPort { count: port.count, sample: port.sample }).collect(),
                dropped: report.dropped,
                logs: report.logs,
                error: report.error.or_else(|| source_errors.get(&node.id).cloned()).or(deliver_error),
                items,
            }
        })
        .collect();
    Ok(WorkflowPreviewOut { machine: LOCAL.to_owned(), workflow: workflow.id, nodes })
}

enum Signal {
    /// Workflow files changed: the paths the event named, none when it only says that events were lost.
    Change(Vec<PathBuf>),
    /// The watch is live: read the folder again, because a change before this point produced no event. The thread keeps the watcher.
    Watching(notify::RecommendedWatcher),
    Stop,
}

/// Keeps the workflow folder's watch and its reload thread alive. Dropping it stops both.
struct Watch {
    signals: Sender<Signal>,
}

impl Drop for Watch {
    fn drop(&mut self) {
        let _ = self.signals.send(Signal::Stop);
    }
}

/// The watched folders and the plan they came from.
#[derive(Default)]
pub(crate) struct Watches {
    plan: Vec<Folder>,
    by_folder: BTreeMap<PathBuf, Watch>,
}

fn start_watch(inner: &Arc<Inner>, folder: PathBuf) -> Option<Watch> {
    let (tx, rx) = channel::<Signal>();
    let events = tx.clone();
    let reach = Arc::downgrade(inner);
    let file_events = inner.options.file_events;
    let running = Running::default();
    let spawned = std::thread::Builder::new().name("inbox-watch".into()).spawn(move || {
        // Set up apart: on macOS a new watch can take many seconds, and the check must run meanwhile.
        if file_events {
            let (watched, wanted) = (folder.clone(), running.wanted());
            let setup = std::thread::Builder::new().name("inbox-watch-setup".into()).spawn(move || {
                if let Some(watcher) = start_in_turn(wanted, || watch_folder(&watched, events.clone())) {
                    let _ = events.send(Signal::Watching(watcher));
                }
            });
            if let Err(e) = setup {
                tracing::warn!(error = %e, "cannot start the workflow file watch");
            }
        }
        let mut _watcher = None;
        // On a loaded macOS FSEvents can take many seconds to start a watch or deliver an event (t-8gb3ncx8), so the look is what
        // makes an edit seen; the file watch only makes it sooner.
        let mut pace = LookPace::new(&folder);
        // None, so the first look reloads: the plan's own read came before it.
        let mut last: Option<WorkflowFiles> = None;
        loop {
            let signalled = match rx.recv_timeout(pace.wait()) {
                Ok(Signal::Stop) | Err(RecvTimeoutError::Disconnected) => return,
                Ok(Signal::Change(paths)) => {
                    pace.event(&paths);
                    true
                }
                Ok(Signal::Watching(live)) => {
                    _watcher = Some(live);
                    true
                }
                Err(RecvTimeoutError::Timeout) => false,
            };
            if signalled {
                while let Ok(next) = rx.recv_timeout(DEBOUNCE) {
                    match next {
                        Signal::Stop => return,
                        Signal::Change(paths) => pace.event(&paths),
                        Signal::Watching(live) => _watcher = Some(live),
                    }
                }
            }
            let now = workflow_files(&folder);
            let changed = last.as_ref().map(|last| differing(last, &now));
            pace.looked(changed.iter().flatten());
            if !signalled && changed.is_some_and(|changed| changed.is_empty()) {
                continue;
            }
            last = Some(now);
            let Some(inner) = reach.upgrade() else { return };
            reload(&inner);
        }
    });
    match spawned {
        Ok(_) => Some(Watch { signals: tx }),
        Err(e) => {
            tracing::warn!(error = %e, "cannot start the workflow watcher");
            None
        }
    }
}

/// A folder's workflow files, each with its modified time and size.
type WorkflowFiles = BTreeMap<PathBuf, ktrlr_config_watch::Stamp>;

fn differing(before: &WorkflowFiles, after: &WorkflowFiles) -> Vec<PathBuf> {
    before.keys().chain(after.keys().filter(|path| !before.contains_key(*path))).filter(|path| before.get(*path) != after.get(*path)).cloned().collect()
}

fn workflow_files(folder: &Path) -> WorkflowFiles {
    std::fs::read_dir(folder)
        .into_iter()
        .flatten()
        .flatten()
        .filter(|entry| entry.path().extension().is_some_and(|ext| ext == WORKFLOW_EXTENSION))
        .filter_map(|entry| entry.metadata().ok().map(|meta| (entry.path(), Some(ktrlr_config_watch::stamp_of(&meta)))))
        .collect()
}

/// Only `.yaml` files count: the reload writes `.error` files into the same folder, and reacting to them would loop.
fn watch_folder(folder: &Path, signals: Sender<Signal>) -> Option<notify::RecommendedWatcher> {
    let watcher = notify::recommended_watcher(move |event: notify::Result<notify::Event>| {
        let Ok(mut event) = event else { return };
        if event.need_rescan() {
            let _ = signals.send(Signal::Change(Vec::new()));
            return;
        }
        // Linux reports each open too, and the reload opens every file: taking those would reload forever.
        if matches!(event.kind, notify::EventKind::Access(_)) {
            return;
        }
        event.paths.retain(|path| path.extension().is_some_and(|ext| ext == WORKFLOW_EXTENSION));
        if !event.paths.is_empty() {
            let _ = signals.send(Signal::Change(event.paths));
        }
    });
    let mut watcher = match watcher {
        Ok(watcher) => watcher,
        Err(e) => {
            tracing::warn!(error = %e, "cannot start the workflow watcher");
            return None;
        }
    };
    if let Err(e) = watcher.watch(folder, RecursiveMode::NonRecursive) {
        tracing::warn!(error = %e, folder = %folder.display(), "cannot watch the workflows");
        return None;
    }
    Some(watcher)
}

// ---- poller ------------------------------------------------------------------

#[derive(Clone)]
struct Job {
    address: String,
    /// `<workflow>/<node>` for the exec and cron items it makes: the original's workflow id for a plugin copy.
    scope: String,
    source: Source,
    /// The workflow as it was when the job was made, with its graph.
    workflow: Workflow,
    node: String,
    generation: u64,
    /// The deliver nodes the source reaches whose inbox exists, each with that inbox's id.
    deliveries: Vec<(String, String)>,
    signature: String,
    /// `workflow.refresh` asked for it: no earlier answer counts.
    refresh: bool,
    /// The first poll since the workflow was off. A cron source's due time then came while it was off, and starts nothing.
    after_off: bool,
}

/// Brings the source statuses in line with the workflows: a source that is new or whose settings, wiring or inboxes changed polls at
/// once, and one that left is forgotten. Returns the polled sources, each with the inboxes it feeds. A source with no deliver node
/// that reaches an existing inbox and no notify node has nothing to deliver, so it is not polled. The poller asks on every turn, so the
/// answer is kept until something it was read from changes; one that a failed store read went into is not kept.
fn sync_sources(inbox: &mut InboxState) -> Arc<Vec<Job>> {
    let wiring = inbox.wiring();
    if let Some((at, jobs)) = &inbox.planned
        && *at == wiring
    {
        return jobs.clone();
    }
    let mut jobs = Vec::new();
    let mut read_all = true;
    for workflow in inbox.workflows.values() {
        for node in &workflow.nodes {
            let NodeKind::Source(source) = &node.kind else {
                continue;
            };
            let reached = inbox.deliveries(workflow, &node.id).unwrap_or_else(|e| {
                tracing::warn!(error = %e, workflow = %workflow.id, "cannot read the inboxes a workflow delivers to");
                read_all = false;
                Vec::new()
            });
            let deliveries: Vec<(String, String)> = reached.iter().filter_map(|(node, target)| Some((node.clone(), target.clone()?))).collect();
            let notifies: Vec<_> = workflow.notifies_of(&node.id).into_iter().map(|(node, notify)| (&node.id, notify)).collect();
            let starts: Vec<_> = workflow.starts_of(&node.id).into_iter().map(|(node, start)| (&node.id, start)).collect();
            if deliveries.is_empty() && notifies.is_empty() && starts.is_empty() {
                continue;
            }
            let address = workflow.address(&node.id);
            let scope = match inbox.store.workflow_scope(&workflow.id) {
                Ok(scope) => format!("{scope}/{}", node.id),
                Err(e) => {
                    tracing::warn!(error = %e, workflow = %workflow.id, "cannot read the workflow's item scope; it keys its own");
                    read_all = false;
                    address.clone()
                }
            };
            let scripts: Vec<_> = workflow.scripts().map(|(node, script)| (&node.id, script)).collect();
            let signature = format!("{source:?}{reached:?}{scripts:?}{notifies:?}{starts:?}{:?}", workflow.wires);
            let status = inbox.sources.entry(address.clone()).or_default();
            if status.signature != signature {
                status.signature.clone_from(&signature);
                status.force = true;
            }
            let generation = inbox.generations.get(&workflow.id).copied().unwrap_or_default();
            jobs.push(Job { address, scope, source: source.clone(), workflow: workflow.clone(), node: node.id.clone(), generation, deliveries, signature, refresh: false, after_off: false });
        }
    }
    inbox.sources.retain(|address, _| jobs.iter().any(|job| job.address == *address));
    let jobs = Arc::new(jobs);
    inbox.planned = read_all.then(|| (wiring, jobs.clone()));
    jobs
}

/// The sources whose turn has come, marked as started, and how long until the next one is due. A source of a workflow that
/// `runs` says no to keeps its status and is left alone, so it polls at once when the workflow runs again.
fn due(state: &mut State, runs: &dyn Fn(&str) -> bool) -> (Vec<Job>, Duration) {
    let now = Instant::now();
    let mut wait = LONGEST_NAP;
    let mut due = Vec::new();
    for job in sync_sources(&mut state.inbox).iter() {
        if !runs(&job.workflow.id) {
            if let Some(status) = state.inbox.sources.get_mut(&job.address) {
                status.force = true;
                status.was_off = true;
            }
            continue;
        }
        let status = state.inbox.sources.get_mut(&job.address).expect("sync_sources made the status");
        let ready = status.force || status.started.is_none_or(|started| now.duration_since(started) >= job.source.interval());
        if ready {
            let mut job = job.clone();
            job.refresh = std::mem::take(&mut status.refresh);
            job.after_off = std::mem::take(&mut status.was_off);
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
    // The workflows are in force before the first call, so a client that connects at once lists them.
    follow_folder(inner);

    let (tx, rx) = channel();
    *lock(&inner.inbox.wake) = Some(tx);
    let reach = Arc::downgrade(inner);
    let spawned = std::thread::Builder::new().name("inbox-poll".into()).spawn(move || {
        let mut next_retention = i64::MIN;
        let mut pulls_asked: Option<Instant> = None;
        // Script runtimes cannot leave the thread that made them, so the poller keeps them: one per workflow, made again when the workflow
        // loads again, which also resets the `state` of its nodes.
        let mut runtimes: HashMap<String, (u64, ScriptRuntime)> = HashMap::new();
        let mut exec = ExecRuns::default();
        loop {
            let Some(inner) = reach.upgrade() else { return };
            if inner.stopping.load(Ordering::SeqCst) {
                return;
            }
            // Each job is contained in `poll`; this catches the rest of a turn, so the poller never stops.
            let wait = contain("an inbox poll", || turn(&inner, &mut runtimes, &mut exec, &mut next_retention, &mut pulls_asked)).unwrap_or_else(|_| {
                runtimes.clear();
                LONGEST_NAP
            });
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

/// One turn of the poller: the due sources, and the exec runs that ended. Returns how long until the next source is due.
fn turn(inner: &Arc<Inner>, runtimes: &mut HashMap<String, (u64, ScriptRuntime)>, exec: &mut ExecRuns, next_retention: &mut i64, pulls_asked: &mut Option<Instant>) -> Duration {
    follow_folder(inner);
    expire(inner, next_retention);
    let tick = Instant::now();
    if pulls_asked.is_none_or(|asked| tick.duration_since(asked) >= PULLS_EVERY) {
        *pulls_asked = Some(tick);
        refresh_pulls(inner);
    }
    let (jobs, wait) = due(&mut inner.state(), &|id| runs(inner, id));
    let here = exec.start(inner, jobs);
    prefetch(inner, &here, tick);
    let mut ready: Vec<(Job, Option<Answer>)> = here.into_iter().map(|job| (job, None)).collect();
    // A run that ended after its plugin went off is dropped: its answer would start chats and deliver items.
    ready.extend(exec.finished(inner).into_iter().filter(|(job, _)| runs(inner, &job.workflow.id)).map(|(job, answer)| (job, Some(answer))));
    poll(inner, ready, runtimes, tick);
    runtimes.retain(|id, _| inner.state().inbox.workflows.contains_key(id));
    wait
}

/// Whether the workflow's plugin lets it start anything on this machine.
fn runs(inner: &Inner, workflow: &str) -> bool {
    plugins::stopped(inner, Piece::Workflow(workflow)).is_none()
}

/// A source's answer: its messages, or why it has none.
type Answer = Result<Vec<Value>, String>;

/// The exec sources that run off the poll thread. A command can run for minutes; on the poll thread it would hold back every other
/// source, and a cron due time seen more than `ktrlr_kernel::cron::MISSED_AFTER` late with `missed: skip` would be dropped.
#[derive(Default)]
struct ExecRuns {
    running: HashMap<String, (Job, Receiver<Answer>)>,
    /// A job that came due while its source still ran with other settings, or with a refresh asked: it starts when that run ends,
    /// so a refresh is never lost and one source never runs twice at once.
    queued: HashMap<String, Job>,
    /// Runs that could not start, with why.
    failed: Vec<(Job, Answer)>,
}

impl ExecRuns {
    /// Starts each exec job whose source is not running yet, and returns the other jobs, for the poll thread.
    fn start(&mut self, inner: &Arc<Inner>, jobs: Vec<Job>) -> Vec<Job> {
        let mut here = Vec::new();
        for job in jobs {
            if !matches!(job.source, Source::Exec(_)) {
                here.push(job);
            } else if let Some((running, _)) = self.running.get(&job.address) {
                if running.signature != job.signature || job.refresh {
                    self.queued.insert(job.address.clone(), job);
                }
            } else {
                self.spawn(inner, job);
            }
        }
        here
    }

    fn spawn(&mut self, inner: &Arc<Inner>, job: Job) {
        let Source::Exec(exec) = job.source.clone() else { return };
        let process = plugin_process(inner, &job.workflow.id);
        let (tx, rx) = channel();
        let reach = Arc::downgrade(inner);
        let spawned = std::thread::Builder::new().name("inbox-exec".into()).spawn(move || {
            let _ = tx.send(fetch_exec(&exec, &process));
            if let Some(inner) = reach.upgrade() {
                wake(&inner);
            }
        });
        match spawned {
            Ok(_) => {
                self.running.insert(job.address.clone(), (job, rx));
            }
            Err(e) => self.failed.push((job, Err(format!("the command did not run: cannot start its thread: {e}")))),
        }
    }

    /// The runs that ended, each with its answer. A queued job of the same source starts in its place.
    fn finished(&mut self, inner: &Arc<Inner>) -> Vec<(Job, Answer)> {
        let mut done = std::mem::take(&mut self.failed);
        let mut ended: Vec<(String, Answer)> = Vec::new();
        for (address, (_, rx)) in &self.running {
            match rx.try_recv() {
                Ok(answer) => ended.push((address.clone(), answer)),
                Err(TryRecvError::Empty) => {}
                Err(TryRecvError::Disconnected) => ended.push((address.clone(), Err("the command's runner stopped without an answer".to_owned()))),
            }
        }
        for (address, answer) in ended {
            if let Some((job, _)) = self.running.remove(&address) {
                done.push((job, answer));
            }
            if let Some(next) = self.queued.remove(&address).filter(|next| runs(inner, &next.workflow.id)) {
                self.spawn(inner, next);
            }
        }
        done
    }
}

/// Watches each workflow folder that exists: the machine's own and each plugin's `workflows/`. A machine that never made one watches
/// nothing: every watch is a file-system event stream, and most daemons have no workflows. The folders are looked for on each turn of
/// the poller instead, and any change in the plan (a folder that came or went, a plugin added, renamed or removed) reads them all again.
fn follow_folder(inner: &Arc<Inner>) {
    let plan: Vec<Folder> = folders(inner).into_iter().filter(|folder| folder.path.is_dir()).collect();
    let mut watches = lock(&inner.inbox.watch);
    if watches.plan == plan {
        return;
    }
    watches.by_folder.retain(|path, _| plan.iter().any(|folder| folder.path == *path));
    for folder in &plan {
        if !watches.by_folder.contains_key(&folder.path)
            && let Some(watch) = start_watch(inner, folder.path.clone())
        {
            watches.by_folder.insert(folder.path.clone(), watch);
        }
    }
    watches.plan = plan;
    drop(watches);
    reload(inner);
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

/// Makes the poller look now: a workflow changed, or a refresh named a source.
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
    workflow: String,
}

impl StoreKv {
    fn now(&self) -> i64 {
        (self.inner.options.clock)().timestamp().as_millisecond()
    }

    fn commit(&self, writes: &[KvWrite]) {
        let now = self.now();
        let rows: Vec<_> = writes
            .iter()
            .map(|write| (write.node.clone(), write.key.clone(), write.value.clone(), write.ttl.map(|ttl| now.saturating_add(i64::try_from(ttl.as_millis()).unwrap_or(i64::MAX)))))
            .collect();
        if let Err(error) = self.inner.state().inbox.store.kv_commit(&self.workflow, &rows) {
            tracing::warn!(workflow = %self.workflow, %error, "cannot write the kv rows of a script call");
        }
    }
}

impl KvBackend for StoreKv {
    fn get(&mut self, node: &str, key: &str) -> Option<String> {
        let now = self.now();
        self.inner.state().inbox.store.kv_get(&self.workflow, node, key, now).unwrap_or_else(|error| {
            tracing::warn!(workflow = %self.workflow, %error, "cannot read a kv row");
            None
        })
    }

    fn keys(&mut self, node: &str, prefix: &str) -> Vec<String> {
        let now = self.now();
        self.inner.state().inbox.store.kv_keys(&self.workflow, node, prefix, now, 1000).unwrap_or_else(|error| {
            tracing::warn!(workflow = %self.workflow, %error, "cannot list kv keys");
            Vec::new()
        })
    }
}

/// What a poll's answer becomes after the workflow's graph: the items that reach an inbox, once each (when two branches send one id,
/// the message that arrived last decides its card), and the item keys each inbox takes. Deliver nodes that name one inbox add up.
struct Routed {
    items: Vec<Observation>,
    routes: Vec<(String, Vec<String>)>,
    run: route::Run,
}

fn route_snapshot(inner: &Arc<Inner>, job: &Job, runtime: &ScriptRuntime, messages: Vec<Value>) -> Routed {
    let store = Rc::new(RefCell::new(StoreKv { inner: inner.clone(), workflow: job.workflow.id.clone() }));
    let kv: Kv = store.clone();
    let sources = BTreeMap::from([(job.node.clone(), messages)]);
    let run = route::run(&job.workflow, runtime, &sources, &kv, &mut |writes| store.borrow().commit(writes));
    let mut items: Vec<Observation> = Vec::new();
    let mut routes: Vec<(String, Vec<String>)> = Vec::new();
    for (node, inbox) in &job.deliveries {
        let mut keys: Vec<String> = Vec::new();
        for message in run.landed.get(node).into_iter().flatten() {
            let observation = match route::observation(message, job.source.type_name(), &job.source.key_scope(&job.scope)) {
                Ok(observation) => observation,
                Err(error) => {
                    tracing::warn!(inbox = %inbox, %error, "inbox dropped a message");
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
        match routes.iter_mut().find(|(known, _)| known == inbox) {
            Some((_, known)) => known.extend(keys.into_iter().filter(|key| !known.contains(key)).collect::<Vec<_>>()),
            None => routes.push((inbox.clone(), keys)),
        }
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
/// together, once per item and host, before each source's snapshot is written. A job that comes with an `Answer` (an exec run that
/// ended) is not asked again.
///
/// Each job runs contained: a panic in one is that source's error, its workflow's scripts are compiled again, and the other jobs run.
fn poll(inner: &Arc<Inner>, jobs: Vec<(Job, Option<Answer>)>, runtimes: &mut HashMap<String, (u64, ScriptRuntime)>, now: Instant) {
    let mut observed = Vec::new();
    let mut polled = Vec::new();
    let mut panicked = Vec::new();
    for (job, answer) in jobs {
        if inner.stopping.load(Ordering::SeqCst) {
            return;
        }
        let what = format!("the poll of {}", job.address);
        let outcome = contain(&what, || {
            if let Some(hook) = &inner.options.before_job {
                hook(&job.address);
            }
            observe(inner, &job, answer, runtimes, now)
        });
        panicked.push(outcome.is_err());
        observed.push(outcome.unwrap_or_else(|error| {
            plugins::report_job(inner, Piece::Workflow(&job.workflow.id), Some(error.clone()));
            runtimes.remove(&job.workflow.id);
            Observed { routed: Err(error), answered: Vec::new(), missing: Vec::new() }
        }));
        polled.push(job);
    }
    let looked_up = contain("the lookup of items the sources no longer return", || look_up_missing(inner, &polled, &observed)).unwrap_or_default();
    for ((job, observed), observe_panicked) in polled.iter().zip(observed).zip(panicked) {
        let verdicts = verdicts(job, &observed, &looked_up);
        let what = format!("the poll of {}", job.address);
        let settled = contain(&what, || {
            let starts = settle(inner, job, observed.routed, &verdicts);
            crate::workflow_starts::spawn(inner, starts);
        });
        match settled {
            Ok(()) if !observe_panicked => plugins::report_job(inner, Piece::Workflow(&job.workflow.id), None),
            Ok(()) => {}
            Err(error) => {
                plugins::report_job(inner, Piece::Workflow(&job.workflow.id), Some(error.clone()));
                if let Some(status) = inner.state().inbox.sources.get_mut(&job.address) {
                    status.error = Some(error);
                }
            }
        }
    }
}

fn observe(inner: &Arc<Inner>, job: &Job, answer: Option<Answer>, runtimes: &mut HashMap<String, (u64, ScriptRuntime)>, now: Instant) -> Observed {
    let answer = answer.unwrap_or_else(|| fetch(inner, &job.workflow.id, &job.node, &job.source, max_age(job), now));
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

/// Writes a poll's outcome, unless the workflow reloaded since the job was made: its answer is for settings that are gone, and the
/// reload already queued a new poll. Returns what the start nodes it reaches have to start, for the caller to start once the state
/// lock is released.
fn settle(inner: &Arc<Inner>, job: &Job, routed: Result<Routed, String>, verdicts: &HashMap<String, Option<String>>) -> Vec<crate::workflow_starts::Pending> {
    let mut state = inner.state();
    if state.inbox.sources.get(&job.address).is_none_or(|status| status.signature != job.signature) {
        return Vec::new();
    }
    let now = now_ms();
    if let Ok(routed) = &routed {
        record_scripts(&mut state.inbox, &job.workflow, &routed.run.reports, now);
    }
    if let Ok(routed) = &routed {
        raise_notifications(&mut state, job, routed, now);
    }
    let starts = match &routed {
        Ok(routed) => pending_starts(&mut state.inbox, job, routed, now),
        Err(_) => Vec::new(),
    };
    let outcome = routed.and_then(|routed| apply(&mut state, job, &routed, verdicts, now));
    if let Err(error) = &outcome {
        tracing::warn!(source = %job.address, %error, "inbox poll failed");
    }
    if let Some(status) = state.inbox.sources.get_mut(&job.address) {
        status.last_poll_at = Some(now);
        status.error = outcome.err();
    }
    starts
}

/// The messages of this poll that each start node the source reaches has not recorded. A node's first poll records every id it sees
/// and starts nothing, so wiring a node to a source that holds items already does not start a session for each. A cron source's first
/// poll after its workflow was off does the same: its due time came while the workflow was off, as a paused schedule's does.
fn pending_starts(inbox: &mut InboxState, job: &Job, routed: &Routed, now: i64) -> Vec<crate::workflow_starts::Pending> {
    let cron = matches!(job.source, Source::Cron(_));
    let mut pending = Vec::new();
    for (node, start) in job.workflow.starts_of(&job.node) {
        let address = job.workflow.address(&node.id);
        let messages = routed.run.started.get(&node.id).map_or(&[][..], Vec::as_slice);
        let ids: Vec<String> = messages.iter().filter_map(rules::occurrence).map(|(id, _)| id).collect();
        let history = match inbox.store.start_history(&job.workflow.id, &node.id, &ids) {
            Ok(history) => history,
            Err(error) => {
                inbox.start_errors.insert(address, error.to_string());
                continue;
            }
        };
        if !history.baselined {
            if let Err(error) = inbox.store.start_baseline(&job.workflow.id, &node.id, now, &ids) {
                inbox.start_errors.insert(address, error.to_string());
            }
            continue;
        }
        if cron && job.after_off {
            if let Some(error) = ids.iter().find_map(|id| inbox.store.start_claim(&job.workflow.id, &node.id, id, now).err()) {
                inbox.start_errors.insert(address, error.to_string());
            }
            continue;
        }
        let messages = ::inbox::start::candidates(messages, &history.recorded).into_iter().map(|(id, message)| (id, message.clone())).collect();
        pending.push(crate::workflow_starts::Pending {
            workflow_id: job.workflow.id.clone(),
            workflow_name: job.workflow.name.clone(),
            node: node.id.clone(),
            start: start.clone(),
            messages,
            skip_at_cap: cron,
        });
    }
    pending
}

/// Runs the notify nodes the source reaches over this poll's messages: records what they saw, then raises what is new. The record
/// comes first, so a notification that fails to raise is not raised again by the next poll.
fn raise_notifications(state: &mut State, job: &Job, routed: &Routed, now: i64) {
    for (node, notify) in job.workflow.notifies_of(&job.node) {
        let address = job.workflow.address(&node.id);
        let messages = routed.run.notified.get(&node.id).map_or(&[][..], Vec::as_slice);
        match raise_for_node(state, &job.workflow, &node.id, notify, messages, now) {
            Ok(()) => {
                state.inbox.notify_errors.remove(&address);
            }
            Err(error) => {
                tracing::warn!(node = %address, %error, "inbox notify node failed");
                state.inbox.notify_errors.insert(address, error);
            }
        }
    }
}

fn raise_for_node(state: &mut State, workflow: &Workflow, node: &str, notify: &Notify, messages: &[Value], now: i64) -> Result<(), String> {
    let items: Vec<String> = messages.iter().filter_map(rules::occurrence).map(|(item, _)| item).collect();
    let history = state.inbox.store.notify_history(&workflow.id, node, &items).map_err(|e| e.to_string())?;
    let decision = rules::decide(&history, messages, now, notify.cooldown);
    let records: Vec<(String, String, bool)> = decision.records.into_iter().map(|record| (record.item, record.occurrence, record.fired)).collect();
    state.inbox.store.notify_record(&workflow.id, node, now, &records).map_err(|e| e.to_string())?;
    let fired: Vec<&Value> = decision.fire.iter().map(|&index| &messages[index]).collect();
    let level = match notify.level {
        NotifyLevel::Info => NotificationLevel::Info,
        NotifyLevel::Needs => NotificationLevel::Needs,
        NotifyLevel::Error => NotificationLevel::Error,
        NotifyLevel::Success => NotificationLevel::Success,
    };
    for raise in rules::compose(notify, &workflow.name, &fired) {
        let new = NewNotification::raised(LOCAL_MACHINE, NotificationKind::Inbox, level, &raise.title, raise.body.clone(), Some(workflow.name.clone()), NotificationTarget::default());
        raise_inbox(state, new.opening(raise.url.clone()))?;
    }
    Ok(())
}

fn notify_data(row: &Notification) -> Value {
    json!({ "machine": LOCAL, "title": row.title, "body": row.body, "level": row.level.as_str(), "source": row.source, "deliver_to": row.deliver_to, "target_url": row.target_url, "inbox": row.target.inbox, "item": row.target.item, "notification": row.id })
}

/// What the unread notifications may take of a snapshot. On a machine nobody sits at they stay unread and pile up, and a line over the
/// protocol's limit ends the link.
const MAX_NOTIFY_BYTES: usize = 256 << 10;

/// The unread notifications this machine's workflows raised, oldest first, for a hub that did not hear of them. The newest go in first, and one that
/// no longer fits is left out.
pub(crate) fn unread_notifies(state: &State) -> Result<Vec<Value>, RpcError> {
    let rows = state.sessions.notifications(None, usize::MAX, true, Some(NotificationKind::Inbox), Some(LOCAL)).map_err(store_error)?;
    let mut left = MAX_NOTIFY_BYTES;
    let mut fits = |row: &Value| {
        let size = row.to_string().len();
        let fits = size <= left;
        if fits {
            left -= size;
        }
        fits
    };
    let mut rows: Vec<Value> = rows.iter().map(notify_data).filter(|row| fits(row)).collect();
    rows.reverse();
    Ok(rows)
}

/// The workflow's compiled scripts, made again when the workflow loaded since.
fn compiled<'a>(runtimes: &'a mut HashMap<String, (u64, ScriptRuntime)>, job: &Job) -> Result<&'a ScriptRuntime, String> {
    let current = runtimes.get(&job.workflow.id).is_some_and(|(generation, _)| *generation == job.generation);
    if !current {
        runtimes.insert(job.workflow.id.clone(), (job.generation, route::compile(&job.workflow).map_err(|error| format!("scripts: {error}"))?));
    }
    Ok(&runtimes[&job.workflow.id].1)
}

/// Keeps what a run did to each script node: the time it last took a message, and its last error, which a run that reached it without
/// one clears.
fn record_scripts(inbox: &mut InboxState, workflow: &Workflow, reports: &BTreeMap<String, NodeReport>, now: i64) {
    for (node, _) in workflow.scripts() {
        let Some(report) = reports.get(&node.id).filter(|report| report.received > 0) else {
            continue;
        };
        let status = inbox.scripts.entry(workflow.address(&node.id)).or_default();
        status.last_run_at = Some(now);
        status.error.clone_from(&report.error);
    }
}

/// The items this source holds, not archived, that `observations` leave out.
fn missing_items(inner: &Arc<Inner>, job: &Job, observations: &[Observation]) -> Vec<(String, String)> {
    let present: Vec<&str> = observations.iter().map(|o| o.key_id.as_str()).collect();
    let mut state = inner.state();
    if state.inbox.sources.get(&job.address).is_none_or(|status| status.signature != job.signature) {
        return Vec::new();
    }
    // A complete answer speaks for every item of its scope, also the ones a copy or original that shares it delivered.
    if job.source.answers_completely()
        && let Err(error) = state.inbox.store.claim_scope_members(&job.source.key_scope(&job.scope), &job.address)
    {
        tracing::warn!(source = %job.address, %error, "cannot take over the items of the source's scope");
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
/// A source that answers completely (`exec`, `cron`) needs no lookup: what its answer leaves out has ended. GitHub's search returns a page of
/// the matches, so the poll looks its items up, and an item whose lookup failed has no entry.
fn verdicts(job: &Job, observed: &Observed, looked_up: &HashMap<Option<String>, HashMap<ItemRef, Option<String>>>) -> HashMap<String, Option<String>> {
    match &job.source {
        Source::Exec(_) | Source::Cron(_) => ::inbox::exec::absence_verdicts(&observed.missing, &observed.answered).into_iter().collect(),
        Source::Github(github) => {
            let Some(states) = looked_up.get(&github.account) else { return HashMap::new() };
            observed.missing.iter().filter_map(|(id, key)| Some((id.clone(), states.get(&ItemRef::parse(key)?)?.clone()))).collect()
        }
    }
}

/// Asks a source for its items, as the messages its answer holds. A github search answered no longer than `max_age` before `now`,
/// for any source, is not asked again.
fn fetch(inner: &Inner, workflow: &str, node: &str, source: &Source, max_age: Duration, now: Instant) -> Result<Vec<Value>, String> {
    match source {
        Source::Github(github) => inner.github.search(&inner.options.gh_program, &SearchKey::of(github), max_age, now),
        Source::Exec(exec) => fetch_exec(exec, &plugin_process(inner, workflow)),
        Source::Cron(cron) => Ok(cron.message(node, &(inner.options.clock)()).into_iter().collect()),
    }
}

/// How old a github answer a poll accepts: half the interval, so an answer another source asked for counts at most that late, and
/// none after a `workflow.refresh`.
fn max_age(job: &Job) -> Duration {
    if job.refresh { Duration::ZERO } else { job.source.interval() / 2 }
}

/// Asks every github search due now in one go, before the jobs read their answers.
fn prefetch(inner: &Inner, jobs: &[Job], now: Instant) {
    let wanted: Vec<(SearchKey, Duration)> = jobs
        .iter()
        .filter_map(|job| match &job.source {
            Source::Github(github) => Some((SearchKey::of(github), max_age(job))),
            Source::Exec(_) | Source::Cron(_) => None,
        })
        .collect();
    inner.github.prefetch(&inner.options.gh_program, &wanted, now);
}

/// Runs an exec source's command on this machine, in the daemon's environment plus the node's `env`. A run fails whole: a
/// timeout, an exit code that is not 0, output over `MAX_OUTPUT` or output that is not the array `exec::parse_output` reads.
/// Runs an exec node's command. The node's own `env` and `cwd` win over what its plugin gives.
fn fetch_exec(exec: &Exec, plugin: &PluginProcess) -> Result<Vec<Value>, String> {
    let mut command = shell_command(&exec.command);
    command.envs(plugin.env.iter().map(|(name, value)| (name, value)));
    command.envs(&exec.env);
    match (&exec.cwd, &plugin.cwd) {
        (Some(cwd), _) => {
            command.current_dir(crate::paths::expand_home(cwd));
        }
        (None, Some(folder)) => {
            command.current_dir(folder);
        }
        (None, None) => {}
    }
    let with_stderr = |detail: String, stderr: &[u8]| match ::inbox::exec::stderr_excerpt(stderr) {
        excerpt if excerpt.is_empty() => detail,
        excerpt => format!("{detail}: {excerpt}"),
    };
    // One byte over the limit tells an output that is too long from one that is exactly at it.
    let answer = capture_command_group(command, None, exec.timeout, ::inbox::exec::MAX_OUTPUT + 1).map_err(|e| {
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
    let mut cards: Vec<CardChange> = Vec::new();
    for observation in &routed.items {
        let before = state.inbox.store.find(&observation.key_kind, &observation.key_scope, &observation.key_id).map_err(store_failed)?;
        let (id, outcome) = state.inbox.store.upsert(observation, now).map_err(store_failed)?;
        key_ids.insert(&observation.key_id, id.clone());
        if ids.contains(&id) {
            continue;
        }
        if outcome != Outcome::Unchanged {
            changed.push(id.clone());
            cards.push(CardChange { item: id.clone(), before: before.map(|before| before.card), new_in: Vec::new(), now: observation.card.clone() });
        }
        ids.push(id);
    }
    if job.source.answers_completely() {
        state.inbox.store.claim_scope_members(&job.source.key_scope(&job.scope), &job.address).map_err(store_failed)?;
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
    let routes = state.inbox.existing_routes(routed.routes.iter().map(|(inbox, keys)| (inbox.clone(), keys.iter().filter_map(|key| key_ids.get(key.as_str()).cloned()).collect())).collect());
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
    notify_cards(state, &cards)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_snapshot_leaves_out_the_notifications_that_do_not_fit_the_oldest_first() {
        let dir = tempfile::tempdir().unwrap();
        let daemon = crate::Daemon::open_for_test(dir.path());
        let mut state = daemon.inner.state();
        for (title, size) in [("first", 2), ("second", 2), ("third", 2), ("huge", 6)] {
            let body = "x".repeat(MAX_NOTIFY_BYTES * size / 5);
            let new = NewNotification::raised(LOCAL_MACHINE, NotificationKind::Inbox, NotificationLevel::Info, title, Some(body), Some("Work".into()), NotificationTarget::default());
            crate::notifications::append(&mut state, &new).unwrap();
        }
        let listed = unread_notifies(&state).unwrap();
        assert_eq!(listed.iter().map(|row| row["title"].as_str().unwrap()).collect::<Vec<_>>(), ["second", "third"]);
    }

    #[test]
    fn a_poll_routes_nothing_into_an_inbox_deleted_since_it_started() {
        let mut inbox = InboxState::in_memory();
        let gone = inbox.store.create_inbox("Gone", None, 1).unwrap().id;
        let kept = inbox.store.create_inbox("Kept", None, 1).unwrap().id;
        inbox.store.delete_inbox(&gone).unwrap();
        let routes = inbox.existing_routes(vec![(gone, vec!["i1".into()]), (kept.clone(), vec!["i1".into()])]);
        assert_eq!(routes, [(kept, vec!["i1".to_owned()])]);
    }

    #[test]
    fn the_polled_sources_are_worked_out_again_only_when_something_they_come_from_changed() {
        let mut inbox = InboxState::in_memory();
        let target = inbox.store.create_inbox("Mine", None, 1).unwrap().id;
        let text = format!(
            "name: Work\nnodes:\n  - {{id: daily, type: cron, schedule: '0 9 * * *'}}\n  - {{id: here, type: deliver, inbox: {target}}}\n  - {{id: keyed, type: deliver, inbox: $inbox.mine}}\nwires:\n  - {{from: daily, to: here}}\n  - {{from: daily, to: keyed}}\n"
        );
        let addresses = |jobs: &[Job]| jobs.iter().map(|job| job.address.clone()).collect::<Vec<_>>();
        assert!(sync_sources(&mut inbox).is_empty());

        inbox.workflows.insert("lab:work".into(), workflow::parse("lab:work", &text).unwrap());
        let first = sync_sources(&mut inbox);
        assert_eq!(addresses(&first), ["lab:work/daily"]);
        inbox.store.kv_commit("lab:work", &[("node".into(), "k".into(), Some("v".into()), None)]).unwrap();
        assert!(Arc::ptr_eq(&first, &sync_sources(&mut inbox)), "nothing the sources come from changed");

        let file = WorkflowFile { path: "/lab/workflows/work.yaml".into(), shown: String::new(), plugin: Some("lab".into()), writable: true };
        inbox.files.insert("lab:work".into(), file);
        let other = inbox.store.create_inbox("Other", None, 1).unwrap().id;
        assert!(inbox.set_bound(BTreeMap::from([("lab".to_owned(), BTreeMap::from([("mine".to_owned(), other.clone())]))])));
        let bound = sync_sources(&mut inbox);
        assert_eq!(bound[0].deliveries, [("here".to_owned(), target.clone()), ("keyed".to_owned(), other.clone())]);

        inbox.store.share_scope("lab:work", "ops:work").unwrap();
        assert_eq!(sync_sources(&mut inbox)[0].scope, "ops:work/daily");
        *inbox.generations.entry("lab:work".into()).or_default() += 1;
        assert_eq!(sync_sources(&mut inbox)[0].generation, 1);

        inbox.store.delete_inbox(&target).unwrap();
        inbox.store.delete_inbox(&other).unwrap();
        assert!(sync_sources(&mut inbox).is_empty());
        assert!(inbox.sources.is_empty());
    }

    /// A `gh` that prints `gh-answer.json`, and fails while there is none.
    #[cfg(unix)]
    fn fake_gh(inner: &Inner) -> impl Fn(Option<&str>) + use<> {
        use std::os::unix::fs::PermissionsExt as _;
        let (program, answer) = (inner.options.gh_program.clone(), inner.options.paths.data_home.join("gh-answer.json"));
        std::fs::write(&program, "#!/bin/sh\ncat \"$(dirname \"$0\")/gh-answer.json\"\n").unwrap();
        std::fs::set_permissions(&program, std::fs::Permissions::from_mode(0o755)).unwrap();
        move |state| match state {
            None => drop(std::fs::remove_file(&answer)),
            Some(state) => {
                let node = json!({"__typename": "PullRequest", "number": 482, "title": "GitHub's title", "url": "https://github.com/acme/recipes/pull/482", "state": state, "isDraft": false,
                    "updatedAt": "2026-12-05T10:00:00Z", "additions": 214, "deletions": 38, "headRefName": "feat/units", "reviewDecision": "APPROVED", "author": {"login": "robin"},
                    "repository": {"nameWithOwner": "acme/recipes"}, "labels": {"nodes": []}, "commits": {"nodes": [{"commit": {"statusCheckRollup": {"state": "SUCCESS"}}}]}});
                std::fs::write(&answer, json!({"data": {"a0": {"issueOrPullRequest": node}, "a1": {"issueOrPullRequest": node}}}).to_string()).unwrap();
            }
        }
    }

    #[cfg(unix)]
    #[test]
    fn a_posted_pull_request_keeps_the_agents_words_and_follows_github() {
        let root = tempfile::tempdir().unwrap();
        let daemon = crate::Daemon::open_for_test(root.path());
        let inner = &daemon.inner;
        let answer = fake_gh(inner);
        let inbox = inner.state().inbox.store.create_inbox("PRs", None, 1).unwrap().id;
        let input: InboxItemPostIn =
            serde_json::from_value(json!({"inbox": inbox, "title": "Recipes convert units", "body": "Ready to merge.", "kind": "pr", "url": "https://github.com/acme/recipes/pull/482"})).unwrap();
        let card = |id: &str| {
            let state = inner.state();
            let item = state.inbox.store.get(id).unwrap();
            (item.card, item.archived_at.is_some())
        };

        // GitHub does not answer: the card is posted all the same.
        let made = post(inner, None, &input).unwrap();
        assert_eq!((made.key.as_str(), card(&made.id).0.state.as_str()), ("https://github.com/acme/recipes/pull/482", "open"));

        answer(Some("OPEN"));
        refresh_pulls(inner);
        let (open, _) = card(&made.id);
        assert_eq!((open.title.as_str(), open.body.as_str(), open.state.as_str()), ("Recipes convert units", "Ready to merge.", "open"));
        assert_eq!((open.data["repo"].as_str(), open.data["ci"].as_str(), open.data["additions"].as_u64()), (Some("acme/recipes"), Some("passing"), Some(214)), "{:?}", open.data);

        // A repost while GitHub is away keeps what it said last.
        answer(None);
        let again = post(inner, None, &InboxItemPostIn { body: Some("Merge it today.".into()), ..input.clone() }).unwrap();
        assert_eq!((again.id.as_str(), again.created), (made.id.as_str(), false));
        assert_eq!(card(&made.id).0.data, open.data);

        answer(Some("MERGED"));
        refresh_pulls(inner);
        let (merged, archived) = card(&made.id);
        assert_eq!((merged.state.as_str(), archived), ("merged", true));

        // The same words again leave it archived; the news that it shipped shows, and GitHub is not asked about it any more.
        let last = InboxItemPostIn { body: Some("Merge it today.".into()), ..input.clone() };
        post(inner, None, &last).unwrap();
        assert!(card(&made.id).1);
        post(inner, None, &InboxItemPostIn { body: Some("Merged and deployed.".into()), ..input.clone() }).unwrap();
        assert!(!card(&made.id).1, "news brings the card back");
        assert!(inner.state().inbox.store.posted_pulls(::inbox::POST).unwrap().is_empty());

        answer(Some("OPEN"));
        let next = InboxItemPostIn { url: Some("https://github.com/acme/recipes/pull/483".into()), ..input.clone() };
        let shipped = post(inner, None, &next).unwrap();
        answer(Some("MERGED"));
        post(inner, None, &InboxItemPostIn { body: Some("Merged and deployed.".into()), ..next }).unwrap();
        assert_eq!((card(&shipped.id).0.state.as_str(), card(&shipped.id).1), ("merged", false), "the post that brings the merge is there to be read");

        std::fs::write(inner.options.paths.data_home.join("gh-answer.json"), json!({"data": {"a0": null}}).to_string()).unwrap();
        let unknown = InboxItemPostIn { url: Some("https://github.com/acme/recipes/pull/9".into()), ..input };
        assert_eq!(post(inner, None, &unknown).unwrap_err().kind(), ErrorKind::Invalid);
    }

    #[cfg(unix)]
    #[test]
    fn the_poller_asks_about_every_posted_pull_request_when_it_is_time() {
        let root = tempfile::tempdir().unwrap();
        let daemon = crate::Daemon::open_for_test(root.path());
        let inner = &daemon.inner;
        let answer = fake_gh(inner);
        let inbox = inner.state().inbox.store.create_inbox("PRs", None, 1).unwrap().id;
        let made: Vec<String> = [482, 483]
            .map(|number| {
                let input = json!({"inbox": inbox, "title": "T", "kind": "pr", "url": format!("https://github.com/acme/recipes/pull/{number}")});
                post(inner, None, &serde_json::from_value(input).unwrap()).unwrap().id
            })
            .to_vec();
        answer(Some("OPEN"));
        let known = || made.iter().map(|id| inner.state().inbox.store.get(id).unwrap().card.data.contains_key("ci")).collect::<Vec<_>>();
        let mut asked = Some(Instant::now());
        let mut look = |asked: &mut Option<Instant>| drop(turn(inner, &mut HashMap::new(), &mut ExecRuns::default(), &mut i64::MAX.clone(), asked));
        look(&mut asked);
        assert_eq!(known(), [false, false], "not before it is time");
        asked = None;
        look(&mut asked);
        assert_eq!(known(), [true, true]);
        assert!(asked.is_some());
    }

    #[cfg(unix)]
    #[test]
    fn a_card_posted_while_github_answers_about_the_old_one_stays_as_posted() {
        use std::os::unix::fs::PermissionsExt as _;
        let root = tempfile::tempdir().unwrap();
        let daemon = crate::Daemon::open_for_test(root.path());
        let inner = &daemon.inner;
        let answer = fake_gh(inner);
        let inbox = inner.state().inbox.store.create_inbox("PRs", None, 1).unwrap().id;
        let card = |more: Value| {
            let mut input = json!({"inbox": inbox, "title": "T", "key": "k"});
            input.as_object_mut().unwrap().extend(more.as_object().unwrap().clone());
            serde_json::from_value::<InboxItemPostIn>(input).unwrap()
        };
        let id = post(inner, None, &card(json!({"kind": "pr", "url": "https://github.com/acme/recipes/pull/482"}))).unwrap().id;
        answer(Some("MERGED"));
        let (asked, go) = (root.path().join("asked"), root.path().join("go"));
        let script = format!("#!/bin/sh\ntouch '{}'\nwhile [ ! -e '{}' ]; do sleep 0.01; done\ncat \"$(dirname \"$0\")/gh-answer.json\"\n", asked.display(), go.display());
        std::fs::write(&inner.options.gh_program, script).unwrap();
        std::fs::set_permissions(&inner.options.gh_program, std::fs::Permissions::from_mode(0o755)).unwrap();
        std::thread::scope(|threads| {
            let refresh = threads.spawn(|| refresh_pulls(inner));
            test_support::wait_for_some("gh to be asked", || asked.exists().then_some(()));
            post(inner, None, &card(json!({"title": "A note now"}))).unwrap();
            std::fs::write(&go, "").unwrap();
            refresh.join().unwrap();
        });
        let item = inner.state().inbox.store.get(&id).unwrap();
        assert_eq!((item.card.kind, item.card.data.is_empty(), item.archived_at), (Kind::Note, true, None));
    }

    #[test]
    fn an_answer_with_large_cards_stops_early_and_names_the_next_page() {
        let root = tempfile::tempdir().unwrap();
        let daemon = crate::Daemon::open_for_test(root.path());
        let mut state = daemon.inner.state();
        let inbox = state.inbox.store.create_inbox("Logs", None, 1).unwrap().id;
        for n in 0..5 {
            let card = Card { title: format!("{n}"), body: "x".repeat(MAX_LIST_BYTES / 2 - 100), ..Card::default() };
            let observation = Observation { key_kind: ::inbox::POST.into(), key_scope: inbox.clone(), key_id: n.to_string(), updated_at: 0, card };
            let (id, _) = state.inbox.store.upsert(&observation, 10 + n).unwrap();
            state.inbox.store.add_member(&inbox, &id, ::inbox::POST).unwrap();
        }
        let (mut titles, mut before, mut pages) = (Vec::new(), None, 0);
        loop {
            let input: InboxItemListIn = serde_json::from_value(json!({"inbox": inbox, "before": before})).unwrap();
            let listed = item_list(&mut state, &input).unwrap();
            assert!(listed.items.len() <= 2);
            titles.extend(listed.items.iter().map(|item| serde_json::to_value(item).unwrap()["title"].as_str().unwrap().to_owned()));
            pages += 1;
            before = listed.next;
            if before.is_none() {
                break;
            }
        }
        assert_eq!((titles.concat().as_str(), pages), ("43210", 3));
    }

    #[test]
    fn renaming_a_workflows_rows_moves_kv_and_tags_and_leaves_its_file_alone() {
        let root = tempfile::tempdir().unwrap();
        let daemon = crate::Daemon::open_for_test(root.path());
        let inner = &daemon.inner;
        let file = inner.options.paths.config_home.join("workflows/old.yaml");
        std::fs::create_dir_all(file.parent().unwrap()).unwrap();
        std::fs::write(&file, "name: old\n").unwrap();
        {
            let mut state = inner.state();
            state.inbox.store.kv_commit("old", &[("node".into(), "k".into(), Some("v".into()), None)]).unwrap();
            state.sessions.set_item_tags((LOCAL_MACHINE, ItemKind::Workflow, "old"), &["ci".to_owned()]).unwrap();
        }

        rename_workflow_rows(inner, "old", "new").unwrap();

        let state = inner.state();
        assert_eq!(state.inbox.store.kv_get("new", "node", "k", 0).unwrap().as_deref(), Some("v"));
        assert_eq!(state.inbox.store.kv_get("old", "node", "k", 0).unwrap(), None);
        assert_eq!(state.sessions.item_tags((LOCAL_MACHINE, ItemKind::Workflow, "new")).unwrap(), ["ci"]);
        assert!(state.sessions.item_tags((LOCAL_MACHINE, ItemKind::Workflow, "old")).unwrap().is_empty());
        drop(state);
        assert!(file.is_file(), "the file stays where it is");
        assert!(!inner.options.paths.config_home.join("workflows/new.yaml").exists());
    }

    #[test]
    fn renaming_an_id_with_no_rows_changes_nothing_and_a_taken_target_is_refused() {
        let root = tempfile::tempdir().unwrap();
        let daemon = crate::Daemon::open_for_test(root.path());
        let inner = &daemon.inner;
        rename_workflow_rows(inner, "ghost", "other").unwrap();
        {
            let mut state = inner.state();
            state.sessions.set_item_tags((LOCAL_MACHINE, ItemKind::Workflow, "a"), &["x".to_owned()]).unwrap();
            state.sessions.set_item_tags((LOCAL_MACHINE, ItemKind::Workflow, "b"), &["y".to_owned()]).unwrap();
        }
        assert!(rename_workflow_rows(inner, "a", "b").is_err());
        let state = inner.state();
        assert_eq!(state.sessions.item_tags((LOCAL_MACHINE, ItemKind::Workflow, "a")).unwrap(), ["x"]);
        assert_eq!(state.sessions.item_tags((LOCAL_MACHINE, ItemKind::Workflow, "b")).unwrap(), ["y"]);
    }

    // Linux only: inotify reports each open, and its one queue keeps the order, so the last write's event ends the wait.
    #[cfg(target_os = "linux")]
    #[test]
    fn a_reload_sends_its_own_watch_no_change() {
        let root = tempfile::tempdir().unwrap();
        let daemon = crate::Daemon::open_for_test(root.path());
        let inner = &daemon.inner;
        let folder = test_support::wait_for_some("a plugin that holds workflows", || folders(inner).into_iter().next());
        std::fs::create_dir_all(&folder.path).unwrap();
        let (work, last) = (folder.path.join("work.yaml"), folder.path.join("last.yaml"));
        std::fs::write(&work, "name: Work\nnodes: []\n").unwrap();
        let (signals, events) = channel();
        let _watcher = watch_folder(&folder.path, signals).unwrap();

        reload(inner);
        assert!(inner.state().inbox.read_text.contains_key(&format!("{}:work", folder.plugin)), "the reload read the file");
        std::fs::write(&last, "name: Last\nnodes: []\n").unwrap();

        let mut named = Vec::new();
        while !named.contains(&last) {
            if let Signal::Change(paths) = events.recv_timeout(Duration::from_secs(60)).expect("an event for the last write") {
                named.extend(paths);
            }
        }
        assert!(!named.contains(&work), "the reload's own read counts as a change, so it would reload forever: {named:?}");
    }
}
