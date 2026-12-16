//! Past conversations of an agent for a session's repo or chat folder (`conversation.history`), or for a repository or
//! workspace with no session yet (`conversation.past`), read from the agent's own records on the machine (`.hive/research/2026-12-12-agent-conversation-history.md`).
//!
//! Checkouts are recycled and copied on write, so one repo's conversations sit under many folders: the scope matches
//! every checkout ktrlr makes of the repo by its folder name, including ones already deleted, whose records stay.

use std::collections::{HashMap, HashSet};
use std::io::Read;
use std::path::{Path, PathBuf};
use std::sync::{Arc, LazyLock, Mutex};
use std::time::UNIX_EPOCH;

use ktrlr_ops::agent::conversation::{AgentView, ConversationHistoryIn, ConversationHistoryOut, ConversationPastIn, ConversationPastOut, ConversationStatus, PastConversation};
use ktrlr_proto::{ErrorKind, RpcError};
use sessions::{Kind, Session, State as SessionState, git, remote};

use super::store::TranscriptStore;
use super::{Agent, ConvKey, program};
use crate::Inner;
use crate::agent_rows;
use crate::agent_sessions::{self, live_terminals, resolve};

/// A record up to this size is read whole, so its turns can be counted.
const WHOLE_LIMIT: u64 = 4 * 1024 * 1024;
/// How much of a bigger record is read for its title.
const HEAD_LIMIT: u64 = 256 * 1024;
/// The most records one call reads: a query that matches little stops here and says it was cut.
const READ_LIMIT: usize = 400;
const TITLE_CHARS: usize = 160;
/// How many records are summarised together, across threads, before the listing checks whether it has enough rows.
const BATCH: usize = 32;
/// The most threads one listing reads records on: builds and other sessions share the machine.
const READERS: usize = 4;
/// The most summaries the cache keeps; past it, the cache starts over.
const CACHE_LIMIT: usize = 8192;

/// The folders whose conversations belong to a session.
#[derive(Debug, Default)]
pub(crate) struct Scope {
    /// Exact folders, as given and as their real paths.
    pub folders: Vec<String>,
    /// Folder templates of the checkouts ktrlr makes of the repo: `<repos>/<name>-zzzzzz` and its `-cow-` and `-wt-`
    /// forms, where `zzzzzz` stands for any six letters or digits.
    pub checkouts: Vec<String>,
}

/// The six characters a checkout's random id takes in a template.
const ID_SLOT: &str = "zzzzzz";

impl Scope {
    /// Whether a folder name that the agent derives from a working folder with `encode` belongs to the scope.
    pub fn matches_encoded(&self, name: &str, encode: impl Fn(&str) -> String) -> bool {
        self.folders.iter().any(|f| encode(f) == name) || self.checkouts.iter().any(|t| fits_template(name, &encode(t)))
    }

    /// Whether working folder `path` belongs to the scope.
    pub fn matches_path(&self, path: &str) -> bool {
        self.matches_encoded(path, str::to_owned)
    }
}

fn fits_template(name: &str, template: &str) -> bool {
    let Some(at) = template.rfind(ID_SLOT) else { return false };
    name.len() == template.len()
        && name.is_char_boundary(at)
        && name.is_char_boundary(at + ID_SLOT.len())
        && name[..at] == template[..at]
        && name[at + ID_SLOT.len()..] == template[at + ID_SLOT.len()..]
        && name[at..at + ID_SLOT.len()].chars().all(|c| c.is_ascii_lowercase() || c.is_ascii_digit())
}

/// What an agent's record says about one conversation.
#[derive(Clone, Debug, Default, PartialEq)]
pub(crate) struct Summary {
    pub id: String,
    pub title: String,
    pub turns: Option<u32>,
    pub branch: Option<String>,
    pub folder: Option<String>,
}

/// A message as a title: its first line that has text, cut to a length a row shows.
pub(crate) fn title_of(text: &str) -> String {
    let line = text.lines().map(str::trim).find(|l| !l.is_empty()).unwrap_or_default();
    match line.char_indices().nth(TITLE_CHARS) {
        Some((cut, _)) => format!("{}…", line[..cut].trim_end()),
        None => line.to_owned(),
    }
}

fn scope(inner: &Inner, session: &Session) -> Scope {
    let mut folders = vec![session.path.clone()];
    let mut checkouts = Vec::new();
    if session.kind == Kind::Code && !session.remote.is_empty() {
        if let Ok(all) = inner.state().sessions.list() {
            folders.extend(all.into_iter().filter(|s| s.kind == Kind::Code && remote::equivalent(&s.remote, &session.remote)).map(|s| s.path));
        }
        let name = remote::repo_name(&session.remote);
        for repos in real_and_given(&inner.repos_dir.to_string_lossy()) {
            for infix in ["", "-cow", "-wt"] {
                checkouts.push(format!("{}/{name}{infix}-{ID_SLOT}", repos.trim_end_matches('/')));
            }
        }
    }
    let mut folders: Vec<String> = folders.iter().filter(|f| !f.is_empty()).flat_map(|f| real_and_given(f)).collect();
    folders.sort();
    folders.dedup();
    Scope { folders, checkouts }
}

/// A folder as given and as its real path: agents file a folder they reached through a link (/tmp on macOS) under
/// either.
fn real_and_given(folder: &str) -> Vec<String> {
    let mut both = vec![folder.to_owned()];
    if let Ok(real) = dunce::canonicalize(folder) {
        let real = real.to_string_lossy().into_owned();
        if real != folder {
            both.push(real);
        }
    }
    both
}

/// The agent programs whose records this daemon lists, and the ACP agents that said they can list and load.
fn listable(inner: &Inner) -> Vec<String> {
    let mut programs: Vec<String> = ::workspaces::driver::built_ins()
        .iter()
        .map(|driver| driver.name.as_str())
        .filter(|name| Agent::named(name).and_then(|agent| agent.adapter().store(inner)).is_some_and(|store| store.lists()))
        .map(str::to_owned)
        .collect();
    programs.extend(inner.acp_capabilities.listable_programs());
    programs
}

/// An agent that runs a conversation now.
#[derive(Clone, Debug)]
struct Holder {
    conversation: String,
    agent: String,
    /// Its core address. None for a conversation view, which holds it without a terminal.
    terminal: Option<String>,
    /// Its session, for a list that is not one session's own.
    session: Option<String>,
}

impl Holder {
    fn mark(holders: &[Holder], row: &mut PastConversation) {
        let Some(holder) = holders.iter().find(|h| h.conversation == row.id) else { return };
        row.held = Some(holder.agent.clone());
        row.held_terminal = holder.terminal.clone();
        row.held_session = holder.session.clone();
    }
}

/// The agents of the session that run a conversation now, from their rows.
fn held(inner: &Arc<Inner>, session: &Session) -> Vec<Holder> {
    let live = live_terminals(inner, session);
    let state = inner.state();
    agent_sessions::agents_with_live(&state, session, &live)
        .into_iter()
        .filter(|agent| agent.state == sessions::AgentState::Running)
        .filter_map(|agent| {
            let id = agent.conversation?;
            if agent.view == AgentView::Conversation.as_str() {
                let runs = state.conversations.by_key.get(&ConvKey::new(&session.id, &agent.name)).is_some_and(|c| c.status != ConversationStatus::Stopped);
                runs.then_some(Holder { conversation: id, agent: agent.name, terminal: None, session: None })
            } else {
                Some(Holder { conversation: id, agent: agent.name, terminal: Some(agent.terminal?), session: None })
            }
        })
        .collect()
}

/// `held` for every active session that `wanted` picks, each with its session.
fn held_in(inner: &Arc<Inner>, wanted: impl Fn(&Session) -> bool) -> Vec<Holder> {
    let sessions = inner.state().sessions.list().unwrap_or_default();
    sessions.iter().filter(|s| s.state == SessionState::Active && wanted(s)).flat_map(|s| held(inner, s).into_iter().map(|holder| Holder { session: Some(s.id.clone()), ..holder })).collect()
}

/// The session that runs conversation `id` now, if any.
pub(super) fn running_in(inner: &Arc<Inner>, id: &str) -> Option<String> {
    let holds = |s: &Session| agent_rows::rows(&inner.state(), &s.id).iter().any(|row| row.conversation.as_deref() == Some(id));
    held_in(inner, holds).into_iter().find(|holder| holder.conversation == id)?.session
}

/// The conversation ids that agents running in the conversation view hold, with each agent's name.
fn viewed(inner: &Inner, session: &Session) -> Vec<(String, String)> {
    let state = inner.state();
    agent_rows::rows(&state, &session.id)
        .into_iter()
        .filter(|row| row.state == sessions::AgentState::Running && agent_rows::in_conversation(row))
        .filter(|row| state.conversations.by_key.get(&ConvKey::new(&session.id, &row.name)).is_some_and(|c| c.status != ConversationStatus::Stopped))
        .filter_map(|row| Some((row.conversation?, row.name)))
        .collect()
}

/// The agent in the conversation view that runs conversation `id` now, by its name. None when no conversation view runs it.
pub(crate) fn conversation_view_holding(inner: &Inner, session: &Session, id: &str) -> Option<String> {
    viewed(inner, session).into_iter().find(|(held, _)| held == id).map(|(_, name)| name)
}

/// The text of a record for a summary, and whether it is the whole record.
fn read_record(path: &Path, size: u64) -> Option<(String, bool)> {
    let whole = size <= WHOLE_LIMIT;
    let mut bytes = Vec::new();
    std::fs::File::open(path).ok()?.take(if whole { WHOLE_LIMIT } else { HEAD_LIMIT }).read_to_end(&mut bytes).ok()?;
    if !whole {
        bytes.truncate(bytes.iter().rposition(|b| *b == b'\n').map_or(0, |end| end + 1));
    }
    Some((String::from_utf8_lossy(&bytes).into_owned(), whole))
}

/// A record's file as listed: its last write in ms, its size and its path.
type Record = (i64, u64, PathBuf);

/// The summaries of records read before, by path, each with the last write and size it was read at. A record is parsed
/// again only when either changed, so a listing reads the conversations that moved since the last one and stats the
/// rest. Agents append to their records, so a changed record always changes its size or its last write.
#[derive(Default)]
struct SummaryCache(Mutex<HashMap<PathBuf, Seen>>);

/// A record's last write and size when it was summarised, and its summary.
type Seen = (i64, u64, Option<Summary>);

impl SummaryCache {
    fn get(&self, (at, size, path): &Record) -> Option<Option<Summary>> {
        let entries = self.0.lock().unwrap_or_else(|e| e.into_inner());
        entries.get(path).filter(|(seen_at, seen_size, _)| seen_at == at && seen_size == size).map(|(.., summary)| summary.clone())
    }

    fn put(&self, (at, size, path): &Record, summary: Option<Summary>) {
        let mut entries = self.0.lock().unwrap_or_else(|e| e.into_inner());
        if entries.len() >= CACHE_LIMIT && !entries.contains_key(path) {
            entries.clear();
        }
        entries.insert(path.clone(), (*at, *size, summary));
    }
}

/// One cache for the process: a summary depends only on the record's bytes, which its path, last write and size stand
/// for, so daemons in one process (tests) can share it.
static SUMMARIES: LazyLock<SummaryCache> = LazyLock::new(SummaryCache::default);

fn summarize(store: &dyn TranscriptStore, record: &Record) -> Option<Summary> {
    let (text, whole) = read_record(&record.2, record.1)?;
    store.summary(&record.2, &text, whole)
}

/// The summaries of `records`, in their order: cached ones from `cache`, the rest read on up to `READERS` threads and
/// cached.
fn summaries(store: &dyn TranscriptStore, cache: &SummaryCache, records: &[Record]) -> Vec<Option<Summary>> {
    let mut out: Vec<Option<Option<Summary>>> = records.iter().map(|record| cache.get(record)).collect();
    let missing: Vec<usize> = (0..records.len()).filter(|i| out[*i].is_none()).collect();
    if missing.is_empty() {
        return out.into_iter().flatten().collect();
    }
    let threads = READERS.min(missing.len()).min(std::thread::available_parallelism().map_or(1, |n| n.get()));
    let read: Vec<(usize, Option<Summary>)> = if threads <= 1 {
        missing.iter().map(|i| (*i, summarize(store, &records[*i]))).collect()
    } else {
        std::thread::scope(|scope| {
            let workers: Vec<_> =
                missing.chunks(missing.len().div_ceil(threads)).map(|part| scope.spawn(move || part.iter().map(|i| (*i, summarize(store, &records[*i]))).collect::<Vec<_>>())).collect();
            workers.into_iter().flat_map(|w| w.join().unwrap_or_default()).collect()
        })
    };
    for (i, summary) in read {
        cache.put(&records[i], summary.clone());
        out[i] = Some(summary);
    }
    out.into_iter().map(Option::flatten).collect()
}

/// `records` (sorted newest first) with one record for each conversation. A conversation resumed in another checkout has a copy under each
/// folder, with the same file name: `own`, the session's folder, wins, since a resume continues that copy, then the newest.
fn one_per_conversation(records: Vec<Record>, own: Option<&Path>) -> Vec<Record> {
    let name = |path: &Path| path.file_name().map(|name| name.to_owned());
    let is_own = |path: &Path| own.is_some_and(|own| path.parent() == Some(own));
    let in_own: HashSet<_> = records.iter().filter(|(.., path)| is_own(path)).filter_map(|(.., path)| name(path)).collect();
    let mut seen = HashSet::new();
    records.into_iter().filter(|(.., path)| (is_own(path) || name(path).is_none_or(|name| !in_own.contains(&name))) && seen.insert(name(path))).collect()
}

/// The rows of the newest `records` (sorted newest first) that match `words`: at most `limit`, from at most
/// `READ_LIMIT` records. True when it stopped before the end of the records.
fn list(store: &dyn TranscriptStore, cache: &SummaryCache, records: &[Record], words: &[String], limit: usize, held: &[Holder]) -> (Vec<PastConversation>, bool) {
    let mut rows = Vec::new();
    let mut read = 0;
    while read < records.len() {
        if rows.len() == limit || read == READ_LIMIT {
            return (rows, true);
        }
        let batch = &records[read..records.len().min(read + BATCH).min(READ_LIMIT)];
        for (record, summary) in batch.iter().zip(summaries(store, cache, batch)) {
            if rows.len() == limit {
                return (rows, true);
            }
            read += 1;
            let Some(summary) = summary else { continue };
            let mut row = PastConversation {
                id: summary.id,
                title: summary.title,
                updated_at: record.0,
                turns: summary.turns,
                branch: summary.branch.filter(|b| !b.is_empty()),
                folder: summary.folder.unwrap_or_default(),
                ..PastConversation::default()
            };
            if matches_query(&row, words) {
                Holder::mark(held, &mut row);
                rows.push(row);
            }
        }
    }
    (rows, false)
}

fn matches_query(row: &PastConversation, words: &[String]) -> bool {
    let text = format!("{} {} {}", row.title, row.branch.as_deref().unwrap_or_default(), row.id).to_lowercase();
    words.iter().all(|w| text.contains(w.as_str()))
}

/// What a list of past conversations asks for, whoever asks.
struct Ask<'a> {
    agent: Option<&'a str>,
    query: &'a str,
    limit: u32,
    /// The folder whose copy of a conversation wins over a newer one, since a resume continues that copy.
    own: Option<&'a Path>,
}

impl Ask<'_> {
    fn words(&self) -> Vec<String> {
        self.query.split_whitespace().map(str::to_lowercase).collect()
    }
}

#[derive(Default)]
struct Listing {
    agent: String,
    listable: Vec<String>,
    conversations: Vec<PastConversation>,
    truncated: bool,
    unsupported: Option<String>,
}

pub(super) fn history(inner: &Arc<Inner>, input: ConversationHistoryIn) -> Result<ConversationHistoryOut, RpcError> {
    let session = resolve(&inner.state(), &input.session)?;
    let ask = Ask { agent: input.agent.as_deref(), query: &input.query, limit: input.limit, own: Some(Path::new(&session.path)) };
    let Listing { agent, listable, conversations, truncated, unsupported } = listing(inner, &session, &ask, || held(inner, &session))?;
    Ok(ConversationHistoryOut { session: session.id.clone(), machine: session.machine.clone(), agent, listable, conversations, truncated, unsupported })
}

pub(super) fn past(inner: &Arc<Inner>, input: ConversationPastIn) -> Result<ConversationPastOut, RpcError> {
    let place = place(inner, &input)?;
    let default = (place.kind == Kind::Code).then(|| {
        let config = crate::lock(&inner.config);
        crate::rules::resolve(&config.rules, &config.agents, sessions::LOCAL_MACHINE, &place.remote).agent.name
    });
    // A new clone holds no copy of its own. A given folder or a workspace does, and a session there continues it.
    let own = input.remote.is_none().then(|| Path::new(&place.path));
    let ask = Ask { agent: input.agent.as_deref().or(default.as_deref()), query: &input.query, limit: input.limit, own };
    let holders = || {
        held_in(inner, |s| match place.kind {
            Kind::Code => s.kind == Kind::Code && (s.path == place.path || remote::equivalent(&s.remote, &place.remote)),
            Kind::Chat => s.workspace == place.workspace,
        })
    };
    let Listing { agent, listable, conversations, truncated, unsupported } = listing(inner, &place, &ask, holders)?;
    Ok(ConversationPastOut { machine: place.machine.clone(), agent, listable, conversations, truncated, unsupported })
}

/// The repository or workspace as a session there would stand, with no id: it is never stored, and only its folder, remote and
/// workspace count. A repository known by its remote stands in its main folder, else in a checkout that a session has of it. With
/// neither, its path is empty.
fn place(inner: &Arc<Inner>, input: &ConversationPastIn) -> Result<Session, RpcError> {
    let at =
        |path: PathBuf, remote: String| sessions::new_session(String::new(), String::new(), path.to_string_lossy().into_owned(), remote, false, Default::default(), ktrlr_kernel::Timestamp::now());
    if let Some(workspace) = &input.workspace {
        let (key, dir) = crate::chats::folder_of(inner, workspace)?;
        return Ok(Session { kind: Kind::Chat, workspace: Some(key), ..at(dir, String::new()) });
    }
    if let Some(path) = &input.path {
        let folder = dunce::canonicalize(path).ok().filter(|p| p.is_dir()).ok_or_else(|| RpcError::new(ErrorKind::Invalid, format!("{path} is not a folder on this machine")))?;
        let origin = git::origin(&git::SYSTEM, &folder).unwrap_or_default();
        return Ok(at(folder, origin));
    }
    let wanted = input.remote.as_deref().unwrap_or_default().trim();
    let folder = agent_sessions::main_folder(inner, wanted).or_else(|| {
        let sessions = inner.state().sessions.list().unwrap_or_default();
        sessions.into_iter().filter(|s| s.kind == Kind::Code && remote::equivalent(&s.remote, wanted)).map(|s| PathBuf::from(s.path)).find(|p| p.is_dir())
    });
    Ok(at(folder.unwrap_or_default(), wanted.to_owned()))
}

fn listing(inner: &Arc<Inner>, session: &Session, ask: &Ask, holders: impl Fn() -> Vec<Holder>) -> Result<Listing, RpcError> {
    let (command, identity) = match ask.agent {
        Some(agent) => super::resolve_agent(inner, &crate::lock(&inner.config).agents, agent.trim())?,
        None => {
            let (_, command, identity) = super::default_agent(inner, session)?;
            (command, identity)
        }
    };
    let program = identity.map_or_else(|| program(&command), |identity| identity.driver);
    let mut out = Listing { agent: program.clone(), listable: listable(inner), ..Listing::default() };
    if let Some(acp) = super::acp::named(&program) {
        return acp_listing(inner, session, acp, ask, holders, out);
    }
    let store = Agent::named(&program).and_then(|agent| agent.adapter().store(inner)).filter(|store| store.lists());
    let Some(store) = store else {
        out.unsupported = Some(match Agent::named(&program) {
            Some(_) => format!("{program} keeps no history ktrlr can list"),
            None => format!("{program} is not an agent ktrlr knows"),
        });
        return Ok(out);
    };
    if ask.limit == 0 {
        return Ok(out);
    }
    let scope = scope(inner, session);
    let mut files: Vec<(i64, u64, PathBuf)> = store
        .candidates(&scope)
        .into_iter()
        .filter_map(|path| {
            let meta = std::fs::metadata(&path).ok()?;
            let at = meta.modified().ok()?.duration_since(UNIX_EPOCH).ok()?.as_millis() as i64;
            Some((at, meta.len(), path))
        })
        .collect();
    files.sort_by(|a, b| b.0.cmp(&a.0).then_with(|| a.2.cmp(&b.2)));
    let files = one_per_conversation(files, ask.own.and_then(|own| store.folder(own)).as_deref());
    (out.conversations, out.truncated) = list(store.as_ref(), &SUMMARIES, &files, &ask.words(), ask.limit as usize, &holders());
    Ok(out)
}

/// An ACP agent's conversations: from its own `session/list`, asked through a short-lived process of the agent. What it
/// can do is known once any `initialize` of it was seen; until then the first call here starts the probe, also for limit 0.
fn acp_listing(inner: &Arc<Inner>, session: &Session, acp: &'static super::acp::Program, ask: &Ask, holders: impl Fn() -> Vec<Holder>, mut out: Listing) -> Result<Listing, RpcError> {
    // The agent starts in a folder of the repository. With none on this machine it ran in none of them either.
    if session.path.is_empty() {
        return Ok(out);
    }
    let (default_row, session_command, stored) = super::default_agent(inner, session)?;
    let own = super::Agent::stored(stored.as_ref()).is_some_and(|agent| agent.as_str() == acp.name);
    // A full command as `agent` (the one `session.open` takes) is the line to probe, unless the session's own agent is this program.
    let (command, identity) = match ask.agent {
        Some(given) if !own => super::resolve_agent(inner, &crate::lock(&inner.config).agents, given.trim())?,
        _ => (session_command.clone(), stored),
    };
    let base = if command == session_command {
        super::protocol_line(inner, session, default_row.as_ref(), acp.name, &command)?
    } else {
        agent_sessions::wired(inner, Some(&sessions::Identity::of(acp.name)), &command)
    };
    let line = acp.acp_line(&acp.without_resume_flags(&base));
    let known = inner.acp_capabilities.get(acp.name, &line);
    if let Some(missing) = known.and_then(|c| c.missing(acp.name)) {
        out.unsupported = Some(missing);
        return Ok(out);
    }
    if known.is_some() && ask.limit == 0 {
        return Ok(out);
    }
    let folders = scope(inner, session).folders;
    let line = crate::agent_wrappers::launch(inner, identity.as_ref(), Path::new(&session.path), &line, crate::agent_wrappers::Io::Pipes)?;
    let probed = super::acp_list::probe(inner, session, acp.name, &line, &folders, ask.limit > 0)
        .map_err(|e| RpcError::new(ErrorKind::Unavailable, format!("cannot list {}'s past conversations: {e}", acp.name)))?;
    out.listable = listable(inner);
    if let Some(missing) = probed.capabilities.missing(acp.name) {
        out.unsupported = Some(missing);
        return Ok(out);
    }
    let held = holders();
    let words = ask.words();
    let mut rows: Vec<PastConversation> = probed
        .conversations
        .into_iter()
        .map(|listed| {
            let mut row = PastConversation { id: listed.id, title: listed.title, updated_at: listed.updated_at, folder: listed.folder, ..PastConversation::default() };
            Holder::mark(&held, &mut row);
            row
        })
        .filter(|row| matches_query(row, &words))
        .collect();
    rows.sort_by(|a, b| b.updated_at.cmp(&a.updated_at).then_with(|| a.id.cmp(&b.id)));
    out.truncated = probed.cut || rows.len() > ask.limit as usize;
    rows.truncate(ask.limit as usize);
    out.conversations = rows;
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn claude_name(path: &str) -> String {
        path.chars().map(|c| if c.is_ascii_alphanumeric() || c == '-' { c } else { '-' }).collect()
    }

    #[test]
    fn a_scope_matches_every_checkout_of_the_repo_and_nothing_else() {
        let scope = Scope { folders: vec!["/work/app".into()], checkouts: vec!["/d/repos/app-zzzzzz".into(), "/d/repos/app-cow-zzzzzz".into(), "/d/repos/app-wt-zzzzzz".into()] };
        for yes in ["/work/app", "/d/repos/app-ab12cd", "/d/repos/app-cow-x9y8z7", "/d/repos/app-wt-000000"] {
            assert!(scope.matches_path(yes), "{yes}");
            assert!(scope.matches_encoded(&claude_name(yes), claude_name), "{yes} as claude names it");
        }
        for no in ["/work/app2", "/d/repos/my-app-ab12cd", "/d/repos/app-cow-ab12c", "/d/repos/app-ABCDEF", "/d/repos/app-ab12cd/sub", "/d/repos/other-ab12cd"] {
            assert!(!scope.matches_path(no), "{no}");
            assert!(!scope.matches_encoded(&claude_name(no), claude_name), "{no} as claude names it");
        }
    }

    /// Rows from records whose first line is the title; a record that says "nothing" has no row. Counts its reads.
    #[derive(Default)]
    struct Fake(std::sync::atomic::AtomicUsize);

    impl TranscriptStore for Fake {
        fn has(&self, _cwd: Option<&str>, _id: &str) -> bool {
            true
        }
        fn newest(&self, _cwd: &str, _since: std::time::SystemTime, _exclude: &[String]) -> Option<String> {
            None
        }
        fn file(&self, _cwd: &str, _id: &str) -> Option<PathBuf> {
            None
        }
        fn history(&self, _cwd: &str, _id: &str) -> super::super::store::HistoryMeta {
            Default::default()
        }
        fn summary(&self, path: &Path, text: &str, whole: bool) -> Option<Summary> {
            self.0.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
            let title = title_of(text);
            (title != "nothing").then(|| Summary { id: path.file_stem().unwrap().to_string_lossy().into_owned(), title, turns: whole.then_some(1), ..Summary::default() })
        }
    }

    impl Fake {
        fn reads(&self) -> usize {
            self.0.load(std::sync::atomic::Ordering::SeqCst)
        }
    }

    /// `count` records named r0, r1, ..., newest first, each titled with its name.
    fn records(dir: &Path, count: usize) -> Vec<Record> {
        (0..count)
            .map(|i| {
                let path = dir.join(format!("r{i}.jsonl"));
                std::fs::write(&path, format!("title {i}\n")).unwrap();
                ((count - i) as i64, std::fs::metadata(&path).unwrap().len(), path)
            })
            .collect()
    }

    fn ids(rows: &[PastConversation]) -> Vec<String> {
        rows.iter().map(|r| r.id.clone()).collect()
    }

    #[test]
    fn a_second_listing_reads_no_record_that_did_not_change() {
        let dir = tempfile::tempdir().unwrap();
        let (store, cache) = (Fake::default(), SummaryCache::default());
        let all = records(dir.path(), 70);
        let (first, _) = list(&store, &cache, &all, &[], 100, &[]);
        assert_eq!(store.reads(), 70);
        let (again, _) = list(&store, &cache, &all, &[], 100, &[]);
        assert_eq!(store.reads(), 70, "every record came from the cache");
        assert_eq!(ids(&first), ids(&again));
        assert_eq!(again[3].title, "title 3");
    }

    #[test]
    fn a_record_that_grew_or_was_written_is_read_again() {
        let dir = tempfile::tempdir().unwrap();
        let (store, cache) = (Fake::default(), SummaryCache::default());
        let mut all = records(dir.path(), 3);
        list(&store, &cache, &all, &[], 100, &[]);
        std::fs::write(&all[1].2, "renamed\nmore\n").unwrap();
        all[1].1 = std::fs::metadata(&all[1].2).unwrap().len();
        let (rows, _) = list(&store, &cache, &all, &[], 100, &[]);
        assert_eq!((store.reads(), rows[1].title.as_str()), (4, "renamed"), "a new size reads the record again");
        std::fs::write(&all[2].2, "nothing\n").unwrap();
        all[2].0 += 1;
        all[2].1 = std::fs::metadata(&all[2].2).unwrap().len();
        let (rows, _) = list(&store, &cache, &all, &[], 100, &[]);
        assert_eq!(store.reads(), 5, "a new last write reads the record again");
        assert_eq!(ids(&rows), ["r0", "r1"], "a record with nothing said has no row, and that is cached too");
        list(&store, &cache, &all, &[], 100, &[]);
        assert_eq!(store.reads(), 5);
    }

    #[test]
    fn a_listing_keeps_the_newest_first_order_across_threads_and_stops_at_the_limit() {
        let dir = tempfile::tempdir().unwrap();
        let (store, cache) = (Fake::default(), SummaryCache::default());
        let all = records(dir.path(), 100);
        let (rows, cut) = list(&store, &cache, &all, &[], 40, &[]);
        assert_eq!(ids(&rows), (0..40).map(|i| format!("r{i}")).collect::<Vec<_>>());
        assert!(cut, "more records were left");
        let (rows, cut) = list(&store, &cache, &all, &[], 100, &[]);
        assert_eq!((rows.len(), cut), (100, false), "the last record fills the limit and none is left");
        let (rows, cut) = list(&store, &cache, &all, &["title".into(), "9".into()], 100, &[]);
        assert_eq!(ids(&rows), ["r9", "r19", "r29", "r39", "r49", "r59", "r69", "r79", "r89", "r90", "r91", "r92", "r93", "r94", "r95", "r96", "r97", "r98", "r99"]);
        assert!(!cut);
    }

    #[test]
    fn a_query_that_matches_little_stops_after_the_read_limit() {
        let dir = tempfile::tempdir().unwrap();
        let (store, cache) = (Fake::default(), SummaryCache::default());
        let all = records(dir.path(), READ_LIMIT + 10);
        let (rows, cut) = list(&store, &cache, &all, &["nomatch".into()], 100, &[]);
        assert!(rows.is_empty() && cut);
        assert_eq!(store.reads(), READ_LIMIT);
    }

    #[test]
    fn a_conversation_with_copies_is_listed_once_as_the_sessions_own_copy_or_the_newest() {
        let record = |at: i64, path: &str| (at, 1, PathBuf::from(path));
        let all = || vec![record(9, "/p/b/c-1.jsonl"), record(8, "/p/c/c-2.jsonl"), record(7, "/p/b/c-2.jsonl"), record(6, "/p/a/c-1.jsonl"), record(5, "/p/a/c-3.jsonl")];
        let kept = |own: Option<&str>| one_per_conversation(all(), own.map(Path::new)).into_iter().map(|(.., path)| path.to_string_lossy().into_owned()).collect::<Vec<_>>();
        assert_eq!(kept(Some("/p/a")), ["/p/c/c-2.jsonl", "/p/a/c-1.jsonl", "/p/a/c-3.jsonl"]);
        assert_eq!(kept(None), ["/p/b/c-1.jsonl", "/p/c/c-2.jsonl", "/p/a/c-3.jsonl"]);
    }

    #[test]
    fn a_held_conversation_names_its_terminal() {
        let dir = tempfile::tempdir().unwrap();
        let all = records(dir.path(), 2);
        let held = [Holder { conversation: "r1".into(), agent: "claude".into(), terminal: Some("t:1".into()), session: None }];
        let (rows, _) = list(&Fake::default(), &SummaryCache::default(), &all, &[], 100, &held);
        assert_eq!((rows[0].held.as_deref(), rows[1].held.as_deref(), rows[1].held_terminal.as_deref()), (None, Some("claude"), Some("t:1")));
    }

    #[test]
    fn a_full_cache_starts_over() {
        let cache = SummaryCache::default();
        for i in 0..=CACHE_LIMIT {
            cache.put(&(0, 0, PathBuf::from(format!("/r{i}"))), None);
        }
        assert_eq!(cache.0.lock().unwrap().len(), 1);
        assert_eq!(cache.get(&(0, 0, PathBuf::from(format!("/r{CACHE_LIMIT}")))), Some(None));
    }

    /// Times a listing of real claude records: `KTRLR_HISTORY_BENCH=<claude projects folder>`. Manual only.
    #[test]
    #[ignore]
    fn bench_a_claude_listing() {
        let Ok(dir) = std::env::var("KTRLR_HISTORY_BENCH") else { return };
        let mut all: Vec<Record> = std::fs::read_dir(&dir)
            .unwrap()
            .flatten()
            .filter_map(|project| std::fs::read_dir(project.path()).ok())
            .flatten()
            .flatten()
            .map(|e| e.path())
            .filter(|p| p.extension().is_some_and(|e| e == "jsonl"))
            .filter_map(|path| {
                let meta = std::fs::metadata(&path).ok()?;
                Some((meta.modified().ok()?.duration_since(UNIX_EPOCH).ok()?.as_millis() as i64, meta.len(), path))
            })
            .collect();
        all.sort_by_key(|r| std::cmp::Reverse(r.0));
        let store = super::super::claude::Store(PathBuf::from(&dir).parent().unwrap().to_owned());
        let started = std::time::Instant::now();
        let sequential = all.iter().take(100).filter_map(|r| summarize(&store, r)).count();
        let old = started.elapsed();
        let cache = SummaryCache::default();
        let started = std::time::Instant::now();
        let (cold_rows, _) = list(&store, &cache, &all, &[], 100, &[]);
        let cold = started.elapsed();
        let started = std::time::Instant::now();
        let (warm_rows, _) = list(&store, &cache, &all, &[], 100, &[]);
        let warm = started.elapsed();
        eprintln!("{} records; sequential, no cache: {old:?} ({sequential}); cold: {cold:?} ({}); warm: {warm:?} ({})", all.len(), cold_rows.len(), warm_rows.len());
    }

    #[test]
    fn a_title_is_the_first_line_with_text_cut_to_a_row() {
        assert_eq!(title_of("\n  fix the build \nmore"), "fix the build");
        let long = "x".repeat(400);
        assert_eq!(title_of(&long).chars().count(), TITLE_CHARS + 1);
    }
}
