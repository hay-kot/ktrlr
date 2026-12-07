//! The `memory.*` ops on this daemon's own memories (`memories.db`). The hub has already sent an op on another machine's
//! memory there, made every id this machine's own and put link targets in the stored form (`machines::memory_route`).
//! No op checks who the caller is: memories are a primitive, and a workflow builds review rules on top.

use ktrlr_ops::core::memory::{MemoryRecall, MemoryRecallIn, MemoryRecallOut, RecallRow, AuthorIn, LinkIn, MemoryAdd, MemoryAddIn, MemoryDelete, MemoryDeleteOut, MemoryEdit, MemoryEditIn, MemoryFeedback, MemoryFeedbackIn, MemoryFilterIn, MemoryList, MemoryListOut, MemoryRestore, MemoryRetire, MemoryRetireIn, MemoryRevisions, MemoryRevisionsOut, MemoryRow, MemorySearch, MemoryShow, MemoryShowOut, DEFAULT_LIST_LIMIT};
use ktrlr_proto::{ErrorKind, RpcError, Topic};
use ::memories::{Author, AuthorKind, Change, Timestamp, LinkKind, ListFilter, Memory, MemoryError, MemoryStore, MemoryUpdate, NewFeedback, NewLink, NewMemory};
use serde_json::json;

use crate::agent_sessions::{agent_name, resolve};
use std::collections::BTreeSet;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use gitdiff::{Base, Repo, Target};
use sessions::Kind;

use crate::{Caller, Ctx, EventHub, Inner, Router, State};

const STATUS_ALL: &str = "all";
const DEFAULT_STATUS: &str = "active";
const DEFAULT_KIND: &str = "lesson";
const SHARED_PROJECTS: [&str; 2] = ["shared", "workspaces/"];

pub(crate) fn memory_error(error: MemoryError) -> RpcError {
    match error {
        MemoryError::NotFound(message) => RpcError::new(ErrorKind::NotFound, message),
        MemoryError::Invalid(message) => RpcError::new(ErrorKind::Invalid, message),
        MemoryError::SecretSuspected(..) => RpcError::new(ErrorKind::Invalid, error.to_string()).hint("leave the secret out: describe where it lives, or link a Drive document that names it"),
        MemoryError::TooNew { .. } => RpcError::new(ErrorKind::Unavailable, error.to_string()),
        MemoryError::Db(cause) => {
            tracing::error!(error = %cause, "memory store failed");
            RpcError::new(ErrorKind::Internal, "internal error")
        }
    }
}

/// Publishes a write on the `memories` topic. Callers hold the state lock, so a snapshot never falls between a write and its event.
pub(crate) fn publish(hub: &mut EventHub, change: Change) {
    let (kind, memory) = match &change {
        Change::Created(memory) => ("memory.created", memory),
        Change::Updated(memory) => ("memory.updated", memory),
        Change::Deleted(memory) => ("memory.deleted", memory),
    };
    hub.publish(Topic::Memories, kind, json!({ "machine": memory.machine, "id": memory.id, "project": memory.project, "repo": memory.repo, "kind": memory.kind, "status": memory.status, "author_kind": memory.author.kind }));
}

/// Who acts. A call with no caller may say: that is how a hub's link passes on its own caller, which this machine cannot
/// see. A call from a session is that session, whatever it says, so an agent cannot write as a person.
fn author(state: &State, caller: Option<&Caller>, given: Option<AuthorIn>) -> Author {
    match (caller, given) {
        (None, Some(given)) => Author { kind: given.kind, agent: given.agent, session: given.session, user: given.user },
        _ => caller_author(state, caller),
    }
}

/// The author of a call from `caller` on this machine.
pub(crate) fn caller_author(state: &State, caller: Option<&Caller>) -> Author {
    match caller {
        Some(caller) if caller.verified && caller.foreign_machine.is_none() => match resolve(state, &caller.id) {
            Ok(session) => Author { kind: AuthorKind::Agent, agent: session.launch.agent.as_deref().map(|command| agent_name(command).to_lowercase()).unwrap_or_default(), session: session.id, user: String::new() },
            Err(_) => Author { kind: AuthorKind::Agent, agent: String::new(), session: caller.id.clone(), user: String::new() },
        },
        Some(caller) => Author { kind: AuthorKind::Human, agent: String::new(), session: String::new(), user: caller.id.clone() },
        None => Author { kind: AuthorKind::Human, agent: String::new(), session: String::new(), user: String::new() },
    }
}

/// The name a revision or a link records for who made it.
fn label(author: &Author) -> String {
    [&author.session, &author.user, &author.agent].into_iter().find(|s| !s.is_empty()).cloned().unwrap_or_default()
}

/// The repository a call means: the one given (empty for none), else the calling session's.
fn caller_repo(state: &State, caller: Option<&Caller>, given: Option<String>) -> String {
    if let Some(repo) = given {
        return repo.trim().to_owned();
    }
    caller.filter(|c| c.foreign_machine.is_none()).and_then(|c| state.sessions.get(&c.id).ok()).map(|session| session.repo).unwrap_or_default()
}

/// A project of owner/repo form is a repository's Drive project; shared and workspaces/<name> have none.
fn repo_of_project(project: &str) -> Option<&str> {
    let is_repo = project.matches('/').count() == 1 && !SHARED_PROJECTS.iter().any(|p| project == *p || project.starts_with(p));
    is_repo.then_some(project)
}

fn new_link(link: LinkIn) -> NewLink {
    NewLink { rel: link.rel, kind: link.kind, target: link.target, path: link.path }
}

pub(crate) fn list_filter(input: &MemoryFilterIn) -> ListFilter {
    let status = match input.status.as_deref().map(str::trim) {
        None | Some("") => Some(DEFAULT_STATUS.to_owned()),
        Some(STATUS_ALL) => None,
        Some(status) => Some(status.to_owned()),
    };
    ListFilter {
        ids: input.ids.clone(),
        project: input.project.clone(),
        repo: input.repo.clone(),
        tag: input.tag.clone(),
        tag_repos: Vec::new(),
        kind: input.kind.clone(),
        status,
        author_kind: input.author_kind,
        path: input.path.clone(),
        score_below: input.score_below,
        limit: input.limit.unwrap_or(DEFAULT_LIST_LIMIT),
    }
}

fn row(store: &MemoryStore, memory: Memory, snippet: String, with_links: bool) -> Result<MemoryRow, RpcError> {
    let links = if with_links { Some(store.links(&memory.id).map_err(memory_error)?) } else { None };
    Ok(MemoryRow { snippet, links, ..MemoryRow::of(memory) })
}

fn show(store: &MemoryStore, id: &str) -> Result<MemoryShowOut, RpcError> {
    let memory = store.get(id).map_err(memory_error)?;
    Ok(MemoryShowOut { links: store.links(id).map_err(memory_error)?, feedback: store.feedback(id).map_err(memory_error)?, revisions: store.revisions(id).map_err(memory_error)?.len(), memory })
}

fn add(ctx: &mut Ctx, input: MemoryAddIn) -> Result<Memory, RpcError> {
    let author = author(ctx.state, ctx.caller, input.author);
    let repo = caller_repo(ctx.state, ctx.caller, input.repo);
    let project = input.project.map(|p| p.trim().to_owned()).unwrap_or_else(|| repo.clone());
    let repo = if repo.is_empty() { repo_of_project(&project).unwrap_or_default().to_owned() } else { repo };
    let new = NewMemory {
        project,
        repo,
        title: input.title,
        body: input.body.unwrap_or_default(),
        kind: input.kind.unwrap_or_else(|| DEFAULT_KIND.to_owned()),
        status: input.status.unwrap_or_default(),
        paths: input.paths,
        tags: input.tags,
        cites: input.cites,
        links: input.links.into_iter().map(new_link).collect(),
        author,
        props: input.props.unwrap_or_default(),
    };
    let (memory, change) = ctx.state.memories.add(new, None).map_err(memory_error)?;
    publish(&mut ctx.state.hub, change);
    Ok(memory)
}

fn edit(ctx: &mut Ctx, input: MemoryEditIn) -> Result<Memory, RpcError> {
    let by = label(&author(ctx.state, ctx.caller, input.author.clone()));
    let (memory, change) = match input.revert_to {
        Some(rev) => ctx.state.memories.revert(&input.id, &by, rev),
        None => {
            let update = MemoryUpdate {
                project: input.project,
                repo: input.repo,
                title: input.title,
                body: input.body,
                kind: input.kind,
                status: input.status,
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
    let feedback = NewFeedback { verdict: input.verdict, note: input.note.unwrap_or_default(), by_kind: author.kind, by: label(&author) };
    let (_, change) = ctx.state.memories.add_feedback(&input.id, feedback).map_err(memory_error)?;
    publish(&mut ctx.state.hub, change);
    show(&ctx.state.memories, &input.id)
}

pub fn memory_handlers(router: &mut Router) {
    router.bind::<MemoryAdd>(add);
    router.bind::<MemoryShow>(|ctx, input| show(&ctx.state.memories, &input.id));
    router.bind::<MemoryList>(|ctx, input| {
        let filter = list_filter(&input);
        let store = &ctx.state.memories;
        let memories = store.list(&filter).map_err(memory_error)?.into_iter().map(|m| row(store, m, String::new(), input.links)).collect::<Result<_, _>>()?;
        Ok(MemoryListOut { memories, machines: Vec::new() })
    });
    router.bind::<MemorySearch>(|ctx, input| {
        let filter = list_filter(&input.filter);
        let store = &ctx.state.memories;
        let memories = store.search(&input.query, &filter).map_err(memory_error)?.into_iter().map(|(m, snippet)| row(store, m, snippet, input.filter.links)).collect::<Result<_, _>>()?;
        Ok(MemoryListOut { memories, machines: Vec::new() })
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
    router.bind_free::<MemoryRecall>(|inner, caller, input| recall(inner, caller, &input));
    router.bind::<MemoryRevisions>(|ctx, input| Ok(MemoryRevisionsOut { revisions: ctx.state.memories.revisions(&input.id).map_err(memory_error)? }));
}

const PATH_HIT: i64 = 100;
const NO_GLOBS: i64 = 1;
const TAG_HIT: i64 = 20;
const TEXT_HIT: i64 = 10;
const STALE: i64 = 50;

/// What a recall ranks against, read under the state lock.
struct Ask {
    repo: String,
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

fn rank(memory: &Memory, paths: &[String], tags: &[String], text_hit: bool, stale: Option<bool>) -> (i64, Vec<String>) {
    let mut rank = memory.score;
    let mut hits = Vec::new();
    if memory.paths.is_empty() {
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
        let repo = input.repo.clone().or_else(|| session.as_ref().map(|s| s.repo.clone())).unwrap_or_default().trim().to_owned();
        if repo.is_empty() {
            return Err(RpcError::new(ErrorKind::Invalid, "recall needs a repository: give repo, or a session that has one").hint("ktrl memory recall --repo owner/repo --path src/main.rs"));
        }
        let filter = ListFilter { repo: Some(repo.clone()), status: Some(DEFAULT_STATUS.to_owned()), limit: 0, ..ListFilter::default() };
        let candidates = state.memories.list(&filter).map_err(memory_error)?;
        let text_hits = match input.query.as_deref().map(str::trim).filter(|q| !q.is_empty()) {
            Some(query) => state.memories.search(query, &filter).map_err(memory_error)?.into_iter().map(|(memory, _)| memory.id).collect(),
            None => BTreeSet::new(),
        };
        Ask { repo, checkout: session.as_ref().and_then(checkout_of), candidates, text_hits }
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
            let (rank, hits) = rank(&memory, &paths, &input.tags, ask.text_hits.contains(&memory.id), stale);
            let updated = memory.updated_at.clone();
            (RecallRow { row: MemoryRow::of(memory), rank, hits, stale }, updated)
        })
        .collect();
    rows.sort_by(|(a, a_at), (b, b_at)| b.rank.cmp(&a.rank).then_with(|| b_at.cmp(a_at)));
    let mut memories: Vec<RecallRow> = rows.into_iter().map(|(row, _)| row).collect();
    let truncated = cut(&mut memories, input.limit(), input.budget(), |row| row.row.title.chars().count());
    Ok(MemoryRecallOut { memories, repo: ask.repo, paths, machines: Vec::new(), truncated })
}

#[cfg(test)]
mod tests {
    use super::repo_of_project;

    #[test]
    fn only_an_owner_repo_project_is_a_repository() {
        assert_eq!(repo_of_project("hay-kot/ktrlr"), Some("hay-kot/ktrlr"));
        assert_eq!(repo_of_project("shared"), None);
        assert_eq!(repo_of_project("workspaces/homelab"), None);
        assert_eq!(repo_of_project("a/b/c"), None);
    }
}
