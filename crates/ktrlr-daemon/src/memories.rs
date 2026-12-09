//! The `memory.*` ops on this daemon's own memories (`memories.db`). The hub has already sent an op on another machine's
//! memory there, made every id this machine's own and put link targets in the stored form (`machines::memory_route`).
//! Every op is a primitive any caller may use, and a workflow builds review rules on top. An approval records whether a
//! person or an agent gave it.

use ::memories::{ApproverKind, Author, AuthorKind, Change, LinkKind, ListFilter, Memory, MemoryError, MemoryStore, MemoryUpdate, NewFeedback, NewLink, NewMemory, NewUse, Timestamp, UseOp};
use ktrlr_ops::agent::memory::{MemoryRecall, MemoryRecallIn, MemoryRecallOut, RecallRow};
use ktrlr_ops::core::machines::LOCAL;
use ktrlr_ops::core::memory::{
    AuthorIn, DEFAULT_LIST_LIMIT, GraphEdge, GraphNode, LinkIn, MAX_GRAPH_NODES, MemoryAdd, MemoryAddIn, MemoryApprove, MemoryApproveIn, MemoryCopy, MemoryCopyIn, MemoryDelete, MemoryDeleteOut,
    MemoryEdit, MemoryEditIn, MemoryFeedback, MemoryFeedbackIn, MemoryFilterIn, MemoryGraph, MemoryGraphIn, MemoryGraphOut, MemoryList, MemoryListOut, MemoryRestore, MemoryRetire, MemoryRetireIn,
    MemoryRevisions, MemoryRevisionsOut, MemoryRow, MemorySearch, MemoryShow, MemoryShowOut, MemoryUses, MemoryUsesOut, UsedBy, uses_cursor,
};
use ktrlr_proto::{ErrorKind, RpcError, Topic};
use serde_json::{Value, json};

use crate::agent_sessions::{agent_name, resolve};
use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};
use std::sync::Arc;

use gitdiff::{Base, Repo, Target};
use sessions::Kind;

use crate::{Caller, Ctx, EventHub, Inner, Router, State};

const STATUS_ALL: &str = "all";
const DEFAULT_STATUS: &str = "active";
const DEFAULT_KIND: &str = "lesson";

pub(crate) fn memory_error(error: MemoryError) -> RpcError {
    match error {
        MemoryError::NotFound(message) => RpcError::new(ErrorKind::NotFound, message),
        MemoryError::Invalid(message) => RpcError::new(ErrorKind::Invalid, message),
        MemoryError::SecretSuspected(..) => RpcError::new(ErrorKind::Invalid, error.to_string()).hint("leave the secret out: describe where it lives, or link a Drive document that names it"),
        MemoryError::TooNew { .. } => RpcError::new(ErrorKind::Unavailable, error.to_string()),
        MemoryError::Db(cause) if stale_schema(&cause) => {
            tracing::error!(error = %cause, "memories.db does not match this build");
            RpcError::new(ErrorKind::Unavailable, "memories.db is from an older ktrlr build: delete memories.db from ktrlr's data folder and restart")
                .hint("stop ktrlr, delete memories.db from its data folder, and start it again")
        }
        MemoryError::Db(cause) => {
            tracing::error!(error = %cause, "memory store failed");
            RpcError::new(ErrorKind::Internal, "internal error")
        }
    }
}

/// A store whose tables lack what this build reads: a memories.db from 0.1.114 to 0.1.118, before the schema settled.
/// Hayden's rule is no migration for it, so the person deletes the file.
fn stale_schema(cause: &rusqlite::Error) -> bool {
    let text = cause.to_string();
    text.contains("no such column") || text.contains("no such table")
}

/// Publishes a write on the `memories` topic. Callers hold the state lock, so a snapshot never falls between a write and its event.
pub(crate) fn publish(hub: &mut EventHub, change: Change) {
    let (kind, memory) = match &change {
        Change::Created(memory) => ("memory.created", memory),
        Change::Updated(memory) => ("memory.updated", memory),
        Change::Deleted(memory) => ("memory.deleted", memory),
    };
    hub.publish(Topic::Memories, kind, json!(MemoryRow::of(memory.clone())));
}

/// Every memory as a list row, whatever its status or owner: a hub keeps them to answer lists while this machine is offline.
pub(crate) fn snapshot(state: &State) -> Result<Vec<Value>, RpcError> {
    let every = ListFilter { status: None, viewer: None, limit: 0, ..ListFilter::default() };
    let memories = state.memories.list(&every).map_err(memory_error)?;
    Ok(memories.into_iter().map(|memory| json!(MemoryRow::of(memory))).collect())
}

/// Who acts. A call with no caller may say: that is how a hub's link passes on its own caller, which this machine cannot
/// see. A call from a session is that session, whatever it says, so an agent cannot write as a person.
fn author(state: &State, caller: Option<&Caller>, given: Option<AuthorIn>) -> Author {
    match (caller, given) {
        (None, Some(given)) => Author { kind: given.kind, agent: given.agent, session: given.session, user: given.user },
        _ => caller_author(state, caller),
    }
}

/// The author of a call from `caller` on this machine. Every caller works for the daemon's user, agents included: an
/// agent's memory belongs to the person it works for.
pub(crate) fn caller_author(state: &State, caller: Option<&Caller>) -> Author {
    let user = state.user.clone();
    match caller {
        Some(caller) if caller.verified && caller.foreign_machine.is_none() => match resolve(state, &caller.id) {
            Ok(session) => Author { kind: AuthorKind::Agent, agent: session.launch.agent.as_deref().map(|command| agent_name(command).to_lowercase()).unwrap_or_default(), session: session.id, user },
            Err(_) => Author { kind: AuthorKind::Agent, agent: String::new(), session: caller.id.clone(), user },
        },
        Some(caller) => Author { kind: AuthorKind::Human, agent: String::new(), session: caller.id.clone(), user },
        None => Author { kind: AuthorKind::Human, agent: String::new(), session: String::new(), user },
    }
}

/// The user whose lists a read fills: the one the call names (a hub names its own), else this daemon's. None, for
/// include_private, leaves every memory in.
fn viewer(state: &State, user: Option<&String>, include_private: bool) -> Option<String> {
    (!include_private).then(|| reader(state, user))
}

fn reader(state: &State, user: Option<&String>) -> String {
    user.filter(|u| !u.trim().is_empty()).cloned().unwrap_or_else(|| state.user.clone())
}

/// A bare `user` scope is the author's own: `user/<name>`.
fn own_scope(scope: String, user: &str) -> String {
    if scope.trim() == ::memories::USER_KIND { ::memories::user_scope(user) } else { scope }
}

/// The name a revision or a link records for who made it.
pub(crate) fn label(author: &Author) -> String {
    [&author.session, &author.user, &author.agent].into_iter().find(|s| !s.is_empty()).cloned().unwrap_or_default()
}

/// The scope a call means: the one given, else the calling session's repo, or a chat's workspace. Only the machine that
/// owns the session knows either, so the hub fills it in before it forwards an add.
pub(crate) fn caller_scope(state: &State, caller: Option<&Caller>) -> Option<String> {
    let session = caller.filter(|c| c.foreign_machine.is_none()).and_then(|c| state.sessions.get(&c.id).ok())?;
    if let Some(workspace) = session.workspace.as_deref().filter(|w| session.kind == Kind::Chat && !w.is_empty()) {
        return Some(format!("workspace/{workspace}"));
    }
    (!session.repo.trim().is_empty()).then(|| ::memories::repo_scope(session.repo.trim()))
}

fn new_link(link: LinkIn) -> NewLink {
    NewLink { rel: link.rel, kind: link.kind, target: link.target, path: link.path }
}

pub(crate) fn list_filter(state: &State, input: &MemoryFilterIn) -> ListFilter {
    let status = match input.status.as_deref().map(str::trim) {
        None | Some("") => Some(DEFAULT_STATUS.to_owned()),
        Some(STATUS_ALL) => None,
        Some(status) => Some(status.to_owned()),
    };
    ListFilter {
        ids: input.ids.clone(),
        scope: input.scope.clone(),
        tag: input.tag.clone(),
        tag_repos: input.tag.as_deref().map(|tag| crate::item_tags::repos_tagged(state, tag)).unwrap_or_default(),
        kind: input.kind.clone(),
        status,
        author_kind: input.author_kind,
        path: input.path.clone(),
        score_below: input.score_below,
        approved: input.approved,
        viewer: viewer(state, input.user.as_ref(), input.include_private),
        owner: input.mine.then(|| reader(state, input.user.as_ref())),
        limit: input.limit.unwrap_or(DEFAULT_LIST_LIMIT),
    }
}

fn row(store: &MemoryStore, memory: Memory, snippet: String, with_links: bool) -> Result<MemoryRow, RpcError> {
    let links = if with_links { Some(store.links(&memory.id).map_err(memory_error)?) } else { None };
    let usage = store.usage(&memory.id).map_err(memory_error)?;
    Ok(MemoryRow { snippet, links, usage, ..MemoryRow::of(memory) })
}

fn show(store: &MemoryStore, id: &str) -> Result<MemoryShowOut, RpcError> {
    let memory = store.get(id).map_err(memory_error)?;
    let usage = store.usage(id).map_err(memory_error)?;
    Ok(MemoryShowOut {
        links: store.links(id).map_err(memory_error)?,
        feedback: store.feedback(id).map_err(memory_error)?,
        revisions: store.revisions(id).map_err(memory_error)?.len(),
        memory,
        stale: None,
        usage,
        use_id: None,
    })
}

/// A client that shows one memory again and again (a view that redraws, an agent that rereads) counts once in this window.
const SHOW_WINDOW: std::time::Duration = std::time::Duration::from_secs(10 * 60);

/// Who a call that returned memories was for: the session, and its repo or chat workspace.
#[derive(Default)]
struct UseCaller {
    session: String,
    repo: String,
    workspace: String,
}

impl UseCaller {
    fn of(session: Option<&sessions::Session>) -> Self {
        let Some(session) = session else { return UseCaller::default() };
        let workspace = session.workspace.clone().filter(|w| session.kind == Kind::Chat && !w.is_empty()).unwrap_or_default();
        UseCaller { session: session.id.clone(), repo: session.repo.trim().to_owned(), workspace }
    }

    /// The calling session when the caller is one of this machine's, else the one a hub named in `used_by`.
    fn calling(state: &State, caller: Option<&Caller>, used_by: Option<&UsedBy>) -> Self {
        match caller.filter(|c| c.foreign_machine.is_none() && !c.id.is_empty()) {
            Some(caller) => match state.sessions.get(&caller.id) {
                Ok(session) => Self::of(Some(&session)),
                Err(_) => UseCaller { session: caller.id.clone(), ..UseCaller::default() },
            },
            None => used_by.map(Self::from).unwrap_or_default(),
        }
    }

    fn uses(&self, op: UseOp, each: impl IntoIterator<Item = (String, Value)>) -> Vec<NewUse> {
        each.into_iter().map(|(memory_id, context)| NewUse { memory_id, op, session: self.session.clone(), repo: self.repo.clone(), workspace: self.workspace.clone(), context }).collect()
    }
}

impl From<&UsedBy> for UseCaller {
    fn from(by: &UsedBy) -> Self {
        UseCaller { session: by.session.clone(), repo: by.repo.clone(), workspace: by.workspace.clone() }
    }
}

/// The calling session of this machine, as a hub names it in a read it makes for that caller. None for a caller that is no
/// session here.
pub(crate) fn used_by(state: &State, caller: Option<&Caller>) -> Option<UsedBy> {
    let by = UseCaller::calling(state, caller, None);
    (!by.session.is_empty()).then(|| UsedBy { session: by.session, repo: by.repo, workspace: by.workspace })
}

/// Records the uses and answers each one's id, in order: None for a use that recorded nothing. A failure is logged and
/// never fails the read that returned the memories.
fn record(state: &mut State, uses: &[NewUse]) -> Vec<Option<String>> {
    if uses.is_empty() {
        return Vec::new();
    }
    state.memories.record_uses(uses, SHOW_WINDOW, USE_KEEP).unwrap_or_else(|e| {
        tracing::warn!(error = %e, "cannot record which memories a call returned");
        vec![None; uses.len()]
    })
}

/// How long a use row stays: long enough to see which memories helped lately. The totals keep the counts after it goes.
const USE_RETENTION: std::time::Duration = std::time::Duration::from_secs(90 * 24 * 60 * 60);
/// The most use rows one memory keeps; past it the oldest go on the next write.
const USE_KEEP: usize = 200;
const USE_PRUNE_EVERY: std::time::Duration = std::time::Duration::from_secs(24 * 60 * 60);

/// Drops the use rows past the retention and the cap, as of `now`. Answers how many went.
pub(crate) fn prune_uses(inner: &Inner, now: &jiff::ZonedDateTime) -> usize {
    let now = Timestamp(i64::try_from(now.timestamp().as_nanosecond()).unwrap_or(i64::MAX));
    match inner.state().memories.prune_uses(now, USE_RETENTION, USE_KEEP) {
        Ok(pruned) => {
            if pruned > 0 {
                tracing::info!(pruned, "memory use retention removed old rows");
            }
            pruned
        }
        Err(e) => {
            tracing::warn!(error = %e, "memory use retention failed");
            0
        }
    }
}

/// Prunes the use rows at start and once a day, by the daemon's clock.
pub(crate) fn start_use_retention(inner: &Arc<Inner>) {
    let reach = Arc::downgrade(inner);
    let spawned = std::thread::Builder::new().name("memory-uses".into()).spawn(move || {
        loop {
            let Some(inner) = reach.upgrade() else { return };
            prune_uses(&inner, &(inner.options.clock)());
            drop(inner);
            std::thread::sleep(USE_PRUNE_EVERY);
        }
    });
    if let Err(e) = spawned {
        tracing::error!(error = %e, "cannot start the memory use retention thread");
    }
}

/// The main folders of the repositories a call's memories cite, looked up once per repository: a lookup may scan the
/// workspace roots.
#[derive(Default)]
struct Folders(BTreeMap<String, Option<PathBuf>>);

impl Folders {
    /// Whether a quote `memory` cites is gone from its repository's main folder on this machine. Run it outside the
    /// state lock: it reads files.
    fn stale(&mut self, inner: &Inner, memory: &Memory) -> Option<bool> {
        if memory.cites.is_empty() {
            return None;
        }
        let repo = memory.scope.strip_prefix("repo/")?;
        let folder = self.0.entry(repo.to_owned()).or_insert_with(|| crate::agent_sessions::repo_folder(inner, repo));
        stale(folder.as_deref(), memory)
    }
}

/// `memory.list` or `memory.search` with each row's stale: rows read under the lock, cites checked after it.
fn listed(inner: &Arc<Inner>, read: impl FnOnce(&mut State) -> Result<Vec<(Memory, MemoryRow)>, RpcError>) -> Result<MemoryListOut, RpcError> {
    let rows = read(&mut inner.state())?;
    let mut folders = Folders::default();
    let memories = rows.into_iter().map(|(memory, row)| MemoryRow { stale: folders.stale(inner, &memory), ..row }).collect();
    Ok(MemoryListOut { memories, machines: Vec::new() })
}

fn add(ctx: &mut Ctx, input: MemoryAddIn) -> Result<Memory, RpcError> {
    let mut author = author(ctx.state, ctx.caller, input.author);
    if let Some(owner) = input.owner.filter(|o| !o.trim().is_empty()) {
        author.user = owner;
    }
    let scope = match input.scope.filter(|s| !s.trim().is_empty()).or_else(|| caller_scope(ctx.state, ctx.caller)) {
        Some(scope) => own_scope(scope, &author.user),
        None => return Err(RpcError::new(ErrorKind::Invalid, "a memory needs a scope: the caller has no repo or workspace to default to").hint("ktrl memory add --scope repo/owner/name ...")),
    };
    let new = NewMemory {
        scope,
        title: input.title,
        body: input.body.unwrap_or_default(),
        kind: input.kind.unwrap_or_else(|| DEFAULT_KIND.to_owned()),
        status: input.status.unwrap_or_default(),
        paths: input.paths,
        tags: input.tags,
        cites: input.cites,
        links: input.links.into_iter().map(new_link).collect(),
        author,
        visibility: input.visibility.unwrap_or_default(),
        props: input.props.unwrap_or_default(),
    };
    let (memory, change) = ctx.state.memories.add(new, None).map_err(memory_error)?;
    publish(&mut ctx.state.hub, change);
    Ok(memory)
}

fn edit(ctx: &mut Ctx, input: MemoryEditIn) -> Result<Memory, RpcError> {
    let actor = author(ctx.state, ctx.caller, input.author.clone());
    let by = label(&actor);
    let (memory, change) = match input.revert_to {
        Some(rev) => ctx.state.memories.revert(&input.id, &by, rev),
        None => {
            let update = MemoryUpdate {
                scope: input.scope.map(|scope| own_scope(scope, &actor.user)),
                title: input.title,
                body: input.body,
                kind: input.kind,
                status: input.status,
                visibility: input.visibility,
                paths: if input.clear_paths { Some(Vec::new()) } else { input.paths },
                add_tags: input.add_tag,
                remove_tags: input.remove_tag,
                cites: if input.clear_cites { Some(Vec::new()) } else { input.cites },
                add_links: input.add_link.into_iter().map(new_link).collect(),
                remove_links: input.remove_link,
                props: input.props,
            };
            ctx.state.memories.update(&input.id, &by, update)
        }
    }
    .map_err(memory_error)?;
    publish(&mut ctx.state.hub, change);
    Ok(memory)
}

fn retire(ctx: &mut Ctx, input: MemoryRetireIn) -> Result<Memory, RpcError> {
    let by = label(&author(ctx.state, ctx.caller, input.author));
    if let Some(replacement) = input.replaced_by.as_deref().filter(|r| !r.is_empty()) {
        // Checked first, so a missing replacement leaves the memory as it was.
        ctx.state.memories.get(replacement).map_err(memory_error)?;
    }
    let (memory, change) = ctx.state.memories.retire(&input.id, &by, &input.reason).map_err(memory_error)?;
    publish(&mut ctx.state.hub, change);
    if let Some(replacement) = input.replaced_by.filter(|r| !r.is_empty()) {
        let link = NewLink { rel: "replaces".into(), kind: LinkKind::Memory, target: input.id.clone(), path: String::new() };
        let (_, change) = ctx.state.memories.update(&replacement, &by, MemoryUpdate { add_links: vec![link], ..Default::default() }).map_err(memory_error)?;
        publish(&mut ctx.state.hub, change);
    }
    Ok(memory)
}

fn feedback(ctx: &mut Ctx, input: MemoryFeedbackIn) -> Result<MemoryShowOut, RpcError> {
    let author = author(ctx.state, ctx.caller, input.author);
    let feedback = NewFeedback { verdict: input.verdict, note: input.note.unwrap_or_default(), by_kind: author.kind, by: label(&author), use_id: input.use_id.unwrap_or_default() };
    let (_, change) = ctx.state.memories.add_feedback(&input.id, feedback).map_err(memory_error)?;
    publish(&mut ctx.state.hub, change);
    show(&ctx.state.memories, &input.id)
}

fn approve(ctx: &mut Ctx, input: MemoryApproveIn) -> Result<MemoryShowOut, RpcError> {
    let author = author(ctx.state, ctx.caller, input.author);
    let relayed_session = ctx.caller.is_some_and(|caller| caller.foreign_machine.is_some());
    let (kind, by) = if author.kind == AuthorKind::Human && !relayed_session {
        // The person's name, not the session label a revision records: the page says who approved it.
        (ApproverKind::Person, if author.user.is_empty() { label(&author) } else { author.user.clone() })
    } else {
        (ApproverKind::Agent, label(&author))
    };
    let (_, change) = ctx.state.memories.approve(&input.id, &by, kind, !input.remove).map_err(memory_error)?;
    publish(&mut ctx.state.hub, change);
    show(&ctx.state.memories, &input.id)
}

pub fn memory_handlers(router: &mut Router) {
    router.bind::<MemoryAdd>(add);
    router.bind_free::<MemoryShow>(|inner, caller, input| {
        let shown = {
            let mut state = inner.state();
            state.memories.get(&input.id).map_err(memory_error)?;
            let use_id = if input.quiet {
                None
            } else {
                let uses = UseCaller::calling(&state, caller, input.used_by.as_ref()).uses(UseOp::Show, [(input.id.clone(), json!({}))]);
                record(&mut state, &uses).into_iter().next().flatten()
            };
            MemoryShowOut { use_id, ..show(&state.memories, &input.id)? }
        };
        let stale = Folders::default().stale(inner, &shown.memory);
        Ok(MemoryShowOut { stale, ..shown })
    });
    router.bind_free::<MemoryList>(|inner, _, input| {
        listed(inner, |state| {
            let store = &state.memories;
            store.list(&list_filter(state, &input)).map_err(memory_error)?.into_iter().map(|m| Ok((m.clone(), row(store, m, String::new(), input.links)?))).collect()
        })
    });
    router.bind_free::<MemorySearch>(|inner, caller, input| {
        listed(inner, |state| {
            let found = state.memories.search(&input.query, &list_filter(state, &input.filter)).map_err(memory_error)?;
            let uses = UseCaller::calling(state, caller, input.used_by.as_ref()).uses(UseOp::Search, found.iter().map(|(m, _)| (m.id.clone(), json!({ "query": input.query }))));
            let ids = record(state, &uses);
            let store = &state.memories;
            found
                .into_iter()
                .zip(ids.into_iter().chain(std::iter::repeat(None)))
                .map(|((m, snippet), use_id)| Ok((m.clone(), MemoryRow { use_id, ..row(store, m, snippet, input.filter.links)? })))
                .collect()
        })
    });
    router.bind::<MemoryEdit>(edit);
    router.bind::<MemoryRetire>(retire);
    router.bind::<MemoryRestore>(|ctx, input| {
        let by = label(&author(ctx.state, ctx.caller, input.author));
        let (memory, change) = ctx.state.memories.restore(&input.id, &by).map_err(memory_error)?;
        publish(&mut ctx.state.hub, change);
        Ok(memory)
    });
    router.bind::<MemoryDelete>(|ctx, input| {
        let change = ctx.state.memories.delete(&input.id).map_err(memory_error)?;
        publish(&mut ctx.state.hub, change);
        Ok(MemoryDeleteOut { id: input.id })
    });
    router.bind::<MemoryFeedback>(feedback);
    router.bind::<MemoryApprove>(approve);
    router.bind::<MemoryGraph>(|ctx, input| own_graph(ctx.state, &input));
    router.bind::<MemoryCopy>(copy_here);
    router.bind_free::<MemoryRecall>(|inner, caller, input| recall(inner, caller, &input));
    router.bind::<MemoryUses>(|ctx, input| {
        let limit = input.limit();
        let after = input.after()?;
        let mut uses = ctx.state.memories.uses(&input.id, limit + 1, after.as_ref().map(|(at, id)| (*at, id.as_str()))).map_err(memory_error)?;
        let more = uses.len() > limit;
        uses.truncate(limit);
        let next = more.then(|| uses.last().map(uses_cursor)).flatten();
        Ok(MemoryUsesOut { uses, next })
    });
    router.bind::<MemoryRevisions>(|ctx, input| Ok(MemoryRevisionsOut { revisions: ctx.state.memories.revisions(&input.id).map_err(memory_error)? }));
}

const PATH_HIT: i64 = 100;
const NO_GLOBS: i64 = 1;
const TAG_HIT: i64 = 20;
const TEXT_HIT: i64 = 10;
/// Equal to a path hit: an approved memory outranks every unapproved one with the same hits and any without a path hit.
const APPROVED: i64 = 100;
const STALE: i64 = 50;
/// What the first scope of a recall chain adds. Each wider scope adds one less, down to nothing. It stays under
/// TEXT_HIT so a word or path match beats a narrower scope.
const FIRST_SCOPE: i64 = 6;

/// What a recall ranks against, read under the state lock.
struct Ask {
    by: UseCaller,
    repo: String,
    chain: Vec<String>,
    checkout: Option<PathBuf>,
    candidates: Vec<Memory>,
    text_hits: BTreeSet<String>,
}

/// The session a recall is for: the one named, else the caller's own when no repo is given. A caller that is no session
/// here (a hub, a plain shell) recalls by repo alone.
fn recall_session(state: &State, caller: Option<&Caller>, input: &MemoryRecallIn) -> Result<Option<sessions::Session>, RpcError> {
    if let Some(reference) = input.session.as_deref().filter(|s| !s.is_empty()) {
        return resolve(state, reference).map(Some);
    }
    if input.repo.is_some() {
        return Ok(None);
    }
    Ok(caller.filter(|c| c.foreign_machine.is_none()).and_then(|c| resolve(state, &c.id).ok()))
}

fn checkout_of(session: &sessions::Session) -> Option<PathBuf> {
    let path = Path::new(&session.path);
    (session.kind != Kind::Chat && !session.path.trim().is_empty() && path.is_dir()).then(|| path.to_owned())
}

/// The files the session's branch changed, with its uncommitted work. A checkout git cannot read gives none: recall still
/// ranks by the paths given, tags and words.
fn changed_files(checkout: &Path) -> Vec<String> {
    match Repo::new(checkout).changes(&Target { base: Base::Branch, ..Target::default() }) {
        Ok((changes, _)) => changes.files.into_iter().map(|file| file.path).collect(),
        Err(e) => {
            tracing::warn!(error = ?e, dir = %checkout.display(), "recall cannot read the session's changes");
            Vec::new()
        }
    }
}

/// Whether a quote a memory cites is gone from its file. None when nothing can be checked.
fn stale(checkout: Option<&Path>, memory: &Memory) -> Option<bool> {
    let checkout = checkout?;
    if memory.cites.is_empty() {
        return None;
    }
    Some(memory.cites.iter().any(|cite| std::fs::read_to_string(checkout.join(&cite.path)).map_or(true, |text| !text.contains(&cite.quote))))
}

/// The scopes a recall reads, narrowest first: a chat's workspace, or a repo with the projects its tags on this machine
/// name, then the scopes the call adds, then `global`. Without a repo or a chat only `global` is built. `global` stays
/// last even when a call names it, because a hub passes a chat's workspace to other machines as an added scope and it
/// must still rank above `global` there.
fn recall_chain(chat_workspace: Option<&str>, repo: &str, project_scopes: &[String], extra: &[String]) -> Vec<String> {
    let mut chain = Vec::new();
    if let Some(workspace) = chat_workspace {
        chain.push(format!("workspace/{workspace}"));
    } else if !repo.is_empty() {
        chain.push(::memories::repo_scope(repo));
        chain.extend(project_scopes.iter().cloned());
    }
    chain.extend(extra.iter().filter(|scope| scope.as_str() != "global").cloned());
    chain.push("global".to_owned());
    let mut seen = BTreeSet::new();
    chain.retain(|scope| seen.insert(scope.clone()));
    chain
}

fn rank(memory: &Memory, position: usize, paths: &[String], tags: &[String], text_hit: bool, stale: Option<bool>) -> (i64, Vec<String>) {
    let mut rank = memory.score + (FIRST_SCOPE - position as i64).max(0);
    let mut hits = Vec::new();
    if ::memories::scope_kind(&memory.scope) != "repo" {
        hits.push("scope".to_owned());
    } else if memory.paths.is_empty() {
        rank += NO_GLOBS;
        hits.push("repo".to_owned());
    } else if paths.iter().any(|path| ::memories::covers(&memory.paths, path)) {
        rank += PATH_HIT;
        hits.push("path".to_owned());
    }
    if memory.tags.iter().any(|tag| tags.contains(tag)) {
        rank += TAG_HIT;
        hits.push("tag".to_owned());
    }
    if text_hit {
        rank += TEXT_HIT;
        hits.push("text".to_owned());
    }
    if memory.approved.is_some() {
        rank += APPROVED;
        hits.push("approved".to_owned());
    }
    if stale == Some(true) {
        rank -= STALE;
    }
    (rank, hits)
}

/// Keeps the first rows within `limit` and a `budget` of title characters, always at least one. Answers whether any were left out.
pub(crate) fn cut<T>(rows: &mut Vec<T>, limit: usize, budget: usize, title: impl Fn(&T) -> usize) -> bool {
    let before = rows.len();
    let mut used = 0;
    let mut keep = 0;
    for row in rows.iter().take(limit) {
        used += title(row);
        if keep > 0 && used > budget {
            break;
        }
        keep += 1;
    }
    rows.truncate(keep);
    keep < before
}

fn recall(inner: &Arc<Inner>, caller: Option<&Caller>, input: &MemoryRecallIn) -> Result<MemoryRecallOut, RpcError> {
    let ask = {
        let state = inner.state();
        let session = recall_session(&state, caller, input)?;
        let chat_workspace = session.as_ref().filter(|s| s.kind == Kind::Chat).and_then(|s| s.workspace.clone()).filter(|w| !w.is_empty());
        let repo = match chat_workspace {
            Some(_) => String::new(),
            None => input.repo.clone().or_else(|| session.as_ref().map(|s| s.repo.clone())).unwrap_or_default().trim().to_owned(),
        };
        let extra = input.scopes.iter().map(|scope| ::memories::parse_scope(scope)).collect::<Result<Vec<_>, _>>().map_err(memory_error)?;
        let projects = if repo.is_empty() { Vec::new() } else { crate::item_tags::repo_project_scopes(&state, &repo) };
        let chain = recall_chain(chat_workspace.as_deref(), &repo, &projects, &extra);
        let filter = ListFilter { status: Some(DEFAULT_STATUS.to_owned()), viewer: viewer(&state, input.user.as_ref(), input.include_private), limit: 0, ..ListFilter::default() };
        let query = input.query.as_deref().map(str::trim).filter(|q| !q.is_empty());
        let mut candidates = Vec::new();
        let mut text_hits = BTreeSet::new();
        for scope in &chain {
            let filter = ListFilter { scope: Some(scope.clone()), ..filter.clone() };
            candidates.extend(state.memories.list(&filter).map_err(memory_error)?);
            if let Some(query) = query {
                text_hits.extend(state.memories.search(query, &filter).map_err(memory_error)?.into_iter().map(|(memory, _)| memory.id));
            }
        }
        // The session recalled for, else whoever called: a recall for a repo still records its caller.
        let by = match &session {
            Some(session) => UseCaller::of(Some(session)),
            None => UseCaller::calling(&state, caller, input.used_by.as_ref()),
        };
        Ask { by, repo, chain, checkout: session.as_ref().and_then(checkout_of), candidates, text_hits }
    };
    let mut paths = ask.checkout.as_deref().map(changed_files).unwrap_or_default();
    for path in &input.paths {
        if !paths.contains(path) {
            paths.push(path.clone());
        }
    }
    let mut rows: Vec<(RecallRow, Timestamp)> = ask
        .candidates
        .into_iter()
        .map(|memory| {
            let stale = stale(ask.checkout.as_deref(), &memory);
            let position = ask.chain.iter().position(|scope| *scope == memory.scope).unwrap_or(ask.chain.len());
            let (rank, hits) = rank(&memory, position, &paths, &input.tags, ask.text_hits.contains(&memory.id), stale);
            let updated = memory.updated_at.clone();
            (RecallRow { row: MemoryRow { stale, ..MemoryRow::of(memory) }, rank, hits }, updated)
        })
        .collect();
    rows.sort_by(|(a, a_at), (b, b_at)| b.rank.cmp(&a.rank).then_with(|| b_at.cmp(a_at)));
    let mut memories: Vec<RecallRow> = rows.into_iter().map(|(row, _)| row).collect();
    let truncated = cut(&mut memories, input.limit(), input.budget(), |row| row.row.title.chars().count());
    {
        let mut state = inner.state();
        let asked = |row: &RecallRow| json!({ "query": input.query, "paths": paths, "tags": input.tags, "rank": row.rank, "hits": row.hits });
        let uses = ask.by.uses(UseOp::Recall, memories.iter().map(|row| (row.row.id.clone(), asked(row))));
        let ids = record(&mut state, &uses);
        for (row, use_id) in memories.iter_mut().zip(ids.into_iter().chain(std::iter::repeat(None))) {
            row.row.usage = state.memories.usage(&row.row.id).unwrap_or_default();
            row.row.use_id = use_id;
        }
    }
    Ok(MemoryRecallOut { memories, repo: ask.repo, scopes: ask.chain, paths, machines: Vec::new(), truncated })
}

/// What a graph walk found. `errors` holds the machines that did not answer, by name.
pub(crate) struct Walked {
    pub nodes: Vec<GraphNode>,
    pub edges: Vec<GraphEdge>,
    pub errors: BTreeMap<String, String>,
    pub truncated: bool,
}

/// Walks links from `seeds` (memory ids as the caller names them) up to `depth` links away. `fetch` answers the rows of
/// `memory.list {ids, links: true}` of one machine, each id and link target named for the caller. `place` splits a memory
/// id into its machine and the machine's own id, or None when no machine here holds it.
pub(crate) fn walk(seeds: Vec<String>, depth: u32, rels: &[String], mut fetch: impl FnMut(&str, &[String]) -> Result<Vec<Value>, String>, place: impl Fn(&str) -> Option<(String, String)>) -> Walked {
    let mut walked = Walked { nodes: Vec::new(), edges: Vec::new(), errors: BTreeMap::new(), truncated: false };
    let mut placed: BTreeSet<String> = BTreeSet::new();
    let mut seen: BTreeSet<String> = seeds.iter().cloned().collect();
    let mut frontier = seeds;
    let missing =
        |id: &str, machine: &str| GraphNode { id: id.to_owned(), kind: LinkKind::Memory, machine: machine.to_owned(), title: String::new(), status: String::new(), path: String::new(), missing: true };
    for hop in 0..=depth {
        let mut by_machine: BTreeMap<String, Vec<(String, String)>> = BTreeMap::new();
        for id in frontier.drain(..) {
            match place(&id) {
                Some((machine, own)) => by_machine.entry(machine).or_default().push((id, own)),
                None => {
                    placed.insert(id.clone());
                    walked.nodes.push(missing(&id, ""));
                }
            }
        }
        let mut next = Vec::new();
        for (machine, ids) in by_machine {
            let own: Vec<String> = ids.iter().map(|(_, own)| own.clone()).collect();
            let rows = match fetch(&machine, &own) {
                Ok(rows) => rows,
                Err(error) => {
                    walked.errors.insert(machine.clone(), error);
                    Vec::new()
                }
            };
            for row in &rows {
                let id = row["id"].as_str().unwrap_or_default().to_owned();
                if !placed.insert(id.clone()) {
                    continue;
                }
                walked.nodes.push(GraphNode {
                    id: id.clone(),
                    kind: LinkKind::Memory,
                    machine: row["machine"].as_str().unwrap_or_default().to_owned(),
                    title: row["title"].as_str().unwrap_or_default().to_owned(),
                    status: row["status"].as_str().unwrap_or_default().to_owned(),
                    path: String::new(),
                    missing: false,
                });
                if hop == depth {
                    continue;
                }
                for link in row["links"].as_array().into_iter().flatten() {
                    let rel = link["rel"].as_str().unwrap_or_default();
                    if !rels.is_empty() && !rels.iter().any(|r| r == rel) {
                        continue;
                    }
                    let target = link["target"].as_str().unwrap_or_default().to_owned();
                    walked.edges.push(GraphEdge { from: id.clone(), to: target.clone(), rel: rel.to_owned(), link: link["id"].as_str().unwrap_or_default().to_owned() });
                    let kind: LinkKind = serde_json::from_value(link["kind"].clone()).unwrap_or(LinkKind::Url);
                    if kind == LinkKind::Memory {
                        if seen.insert(target.clone()) {
                            next.push(target);
                        }
                    } else if placed.insert(target.clone()) {
                        let machine = if kind.is_machine_owned() { target.split_once('/').map(|(m, _)| m.to_owned()).unwrap_or_default() } else { String::new() };
                        walked.nodes.push(GraphNode {
                            id: target,
                            kind,
                            machine,
                            title: String::new(),
                            status: String::new(),
                            path: link["path"].as_str().unwrap_or_default().to_owned(),
                            missing: false,
                        });
                    }
                }
            }
            for (id, _) in ids {
                if placed.insert(id.clone()) {
                    walked.nodes.push(missing(&id, &machine));
                }
            }
            if walked.nodes.len() >= MAX_GRAPH_NODES {
                walked.nodes.truncate(MAX_GRAPH_NODES);
                walked.truncated = true;
                return walked;
            }
        }
        if next.is_empty() {
            break;
        }
        frontier = next;
    }
    walked
}

/// This machine's rows for a walk, named as the hub names its own records (`local/...`).
fn own_rows(state: &State, filter: &ListFilter) -> Result<Vec<Value>, RpcError> {
    let store = &state.memories;
    let mut rows = Vec::new();
    for memory in store.list(filter).map_err(memory_error)? {
        let mut value = serde_json::to_value(row(store, memory, String::new(), true)?).expect("a memory row is JSON");
        crate::machines::qualify::memory_row(LOCAL, &mut value);
        rows.push(value);
    }
    Ok(rows)
}

/// `memory.graph` on this machine's own memories only. The hub's route walks every machine; this answers a call that reaches
/// the handler directly.
fn own_graph(state: &State, input: &MemoryGraphIn) -> Result<MemoryGraphOut, RpcError> {
    let mut filter = list_filter(state, &input.filter);
    if input.filter.status.is_none() {
        filter.status = None;
    }
    let seeds: Vec<String> = if input.from.is_empty() {
        own_rows(state, &filter)?.into_iter().filter_map(|row| row["id"].as_str().map(str::to_owned)).collect()
    } else {
        input.from.iter().map(|id| if id.contains('/') { id.clone() } else { format!("{LOCAL}/{id}") }).collect()
    };
    let place = |id: &str| id.strip_prefix("local/").map(|own| (LOCAL.to_owned(), own.to_owned()));
    let hops = ListFilter { ids: Vec::new(), viewer: filter.viewer.clone(), limit: 0, ..ListFilter::default() };
    let fetch = |_: &str, ids: &[String]| own_rows(state, &ListFilter { ids: ids.to_vec(), ..hops.clone() }).map_err(|e| e.message);
    let walked = walk(seeds, input.depth(), &input.rels, fetch, place);
    Ok(MemoryGraphOut { nodes: walked.nodes, edges: walked.edges, machines: Vec::new(), truncated: walked.truncated })
}

/// The memory a copy makes from `original` (with its links), for the machine whose store gets it.
pub(crate) fn copy_of(original: &Value, links: &[Value], source: &str) -> Value {
    let mut links: Vec<Value> = links.iter().map(|link| json!({ "rel": link["rel"], "kind": link["kind"], "target": link["target"], "path": link["path"].as_str().unwrap_or_default() })).collect();
    links.push(json!({ "rel": "source", "kind": "memory", "target": source }));
    let mut copy = json!({ "links": links, "owner": original["author"]["user"] });
    for key in ["title", "body", "kind", "status", "visibility", "scope", "paths", "tags", "cites", "props"] {
        copy[key] = original[key].clone();
    }
    copy
}

/// `memory.copy` within this machine's own store. The hub's route makes every copy to or from another machine.
fn copy_here(ctx: &mut Ctx, input: MemoryCopyIn) -> Result<Memory, RpcError> {
    let id = input.id.strip_prefix("local/").unwrap_or(&input.id).to_owned();
    let original = serde_json::to_value(ctx.state.memories.get(&id).map_err(memory_error)?).expect("a memory is JSON");
    let links: Vec<Value> = ctx.state.memories.links(&id).map_err(memory_error)?.into_iter().map(|link| serde_json::to_value(link).expect("a link is JSON")).collect();
    let mut add_in: MemoryAddIn = serde_json::from_value(copy_of(&original, &links, &id)).map_err(|e| RpcError::new(ErrorKind::Internal, format!("cannot copy the memory: {e}")))?;
    add_in.author = input.author;
    add(ctx, add_in)
}

#[cfg(test)]
mod tests {
    use super::{recall_chain, walk};
    use serde_json::{Value, json};

    #[test]
    fn a_recall_chain_runs_narrowest_first_and_adds_scopes_once() {
        let strings = |scopes: &[&str]| scopes.iter().map(|s| (*s).to_owned()).collect::<Vec<_>>();
        assert_eq!(recall_chain(Some("home"), "acme/app", &strings(&["project/x"]), &[]), ["workspace/home", "global"], "a chat ignores the repo");
        assert_eq!(
            recall_chain(None, "acme/app", &strings(&["project/x", "project/y"]), &strings(&["global", "workspace/home", "project/x"])),
            ["repo/acme/app", "project/x", "project/y", "workspace/home", "global"]
        );
        assert_eq!(recall_chain(None, "", &[], &strings(&["workspace/home"])), ["workspace/home", "global"], "a chat's workspace from a hub ranks above global");
        assert_eq!(recall_chain(None, "", &[], &[]), ["global"]);
    }

    #[test]
    fn a_walk_stops_at_cycles_and_its_depth_and_marks_what_it_cannot_find() {
        let rows = |ids: &[String]| -> Vec<Value> {
            ids.iter().filter(|id| id.as_str() != "gone").map(|id| {
                let links = match id.as_str() {
                    "a" => json!([{"id": "l1", "rel": "see_also", "kind": "memory", "target": "local/b"}, {"id": "l2", "rel": "source", "kind": "url", "target": "https://x"}]),
                    "b" => json!([{"id": "l3", "rel": "see_also", "kind": "memory", "target": "local/a"}, {"id": "l4", "rel": "see_also", "kind": "memory", "target": "local/c"}, {"id": "l5", "rel": "see_also", "kind": "memory", "target": "m-0123456789abcdef/z"}]),
                    "c" => json!([{"id": "l6", "rel": "see_also", "kind": "memory", "target": "local/gone"}]),
                    _ => json!([]),
                };
                json!({"id": format!("local/{id}"), "machine": "local", "title": id, "status": "active", "links": links})
            }).collect()
        };
        let place = |id: &str| id.strip_prefix("local/").map(|own| ("local".to_owned(), own.to_owned()));
        let ids = |walked: &super::Walked| walked.nodes.iter().map(|n| (n.id.clone(), n.missing)).collect::<Vec<_>>();

        let walked = walk(vec!["local/a".into()], 3, &[], |_, ids| Ok(rows(ids)), place);
        let found = ids(&walked);
        for (id, missing) in [("local/a", false), ("https://x", false), ("local/b", false), ("local/c", false), ("m-0123456789abcdef/z", true), ("local/gone", true)] {
            assert!(found.contains(&(id.to_owned(), missing)), "{id} {missing} in {found:?}");
        }
        assert_eq!(found.len(), 6, "{found:?}");
        assert_eq!(walked.edges.len(), 6, "a cycle adds its edge once and stops");

        let one = walk(vec!["local/a".into()], 1, &["see_also".into()], |_, ids| Ok(rows(ids)), place);
        assert_eq!(ids(&one), [("local/a".to_owned(), false), ("local/b".to_owned(), false)]);
        let down = walk(vec!["local/a".into()], 2, &[], |_, _| Err("box is offline".into()), place);
        assert_eq!((ids(&down), down.errors.len()), (vec![("local/a".to_owned(), true)], 1));
    }
}
