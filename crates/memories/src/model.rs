use clap::ValueEnum;
use ktrlr_kernel::Timestamp;
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};

/// The sizes a memory may have. Recall returns titles, so a title stays short and a long lesson belongs in a Drive document the memory links.
pub mod limits {
    pub const TITLE: usize = 120;
    pub const BODY: usize = 2000;
    /// Kind, status, verdict and link rel: short words of an open vocabulary.
    pub const WORD: usize = 40;
    pub const PATHS: usize = 50;
    pub const CITES: usize = 20;
    pub const QUOTE: usize = 500;
    pub const NOTE: usize = 2000;
    pub const PROPS_BYTES: usize = 16 * 1024;
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize, JsonSchema, ValueEnum)]
#[serde(rename_all = "lowercase")]
pub enum AuthorKind {
    Human,
    Agent,
}

impl AuthorKind {
    pub fn as_str(self) -> &'static str {
        match self {
            AuthorKind::Human => "human",
            AuthorKind::Agent => "agent",
        }
    }

    pub(crate) fn parse(text: &str) -> Option<Self> {
        match text {
            "human" => Some(AuthorKind::Human),
            "agent" => Some(AuthorKind::Agent),
            _ => None,
        }
    }
}

/// Who a list shows a memory to. A preference, not a lock: a private memory is left out of other users' lists,
/// searches, recalls and graphs, and anyone may still read it by id or ask for every user's.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash, Serialize, Deserialize, JsonSchema, ValueEnum)]
#[serde(rename_all = "lowercase")]
pub enum Visibility {
    /// Everyone's lists.
    #[default]
    Shared,
    /// Only its owner's lists: the author's user.
    Private,
}

impl Visibility {
    pub fn as_str(self) -> &'static str {
        match self {
            Visibility::Shared => "shared",
            Visibility::Private => "private",
        }
    }

    pub(crate) fn parse(text: &str) -> Option<Self> {
        match text {
            "shared" => Some(Visibility::Shared),
            "private" => Some(Visibility::Private),
            _ => None,
        }
    }
}

/// What a link points at.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize, JsonSchema, ValueEnum)]
#[serde(rename_all = "lowercase")]
pub enum LinkKind {
    /// Another memory, by its id.
    Memory,
    /// A task or epic, by its id.
    Task,
    /// A review of a session's diff, by its id.
    Review,
    /// A session or chat, by its id.
    Session,
    /// A Drive document: the project id as target and the document as path.
    Drive,
    /// A pull request, as owner/repo#123.
    Pr,
    /// Any URL.
    Url,
}

impl LinkKind {
    pub fn as_str(self) -> &'static str {
        match self {
            LinkKind::Memory => "memory",
            LinkKind::Task => "task",
            LinkKind::Review => "review",
            LinkKind::Session => "session",
            LinkKind::Drive => "drive",
            LinkKind::Pr => "pr",
            LinkKind::Url => "url",
        }
    }

    pub(crate) fn parse(text: &str) -> Option<Self> {
        Some(match text {
            "memory" => LinkKind::Memory,
            "task" => LinkKind::Task,
            "review" => LinkKind::Review,
            "session" => LinkKind::Session,
            "drive" => LinkKind::Drive,
            "pr" => LinkKind::Pr,
            "url" => LinkKind::Url,
            _ => return None,
        })
    }

    /// Whether the target is a record that lives on one machine, so its id names that machine on the wire.
    pub fn is_machine_owned(self) -> bool {
        matches!(self, LinkKind::Memory | LinkKind::Task | LinkKind::Review | LinkKind::Session | LinkKind::Drive)
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct Author {
    pub kind: AuthorKind,
    /// The agent's name (claude, codex, pi), when an agent wrote it.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub agent: String,
    /// The session the author worked in.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub session: String,
    /// The person, or the free name a client gave.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub user: String,
}

/// A line of code a memory rests on. Recall checks that the quote is still in the file.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct Cite {
    /// The file, relative to the repository root.
    pub path: String,
    /// A short piece of the file's text.
    pub quote: String,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct Retired {
    pub at: Timestamp,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub by: String,
    pub reason: String,
}

/// Who gave an approval.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "lowercase")]
pub enum ApproverKind {
    /// Also what a machine that predates the field sends: every earlier approval was a person's.
    #[default]
    Person,
    Agent,
}

impl ApproverKind {
    pub fn as_str(self) -> &'static str {
        match self {
            ApproverKind::Person => "person",
            ApproverKind::Agent => "agent",
        }
    }

    pub(crate) fn parse(text: &str) -> Self {
        if text == "agent" { ApproverKind::Agent } else { ApproverKind::Person }
    }
}

/// An approval of a memory by a person or an agent. It counts apart from the feedback score.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct Approval {
    pub at: Timestamp,
    /// The person's name, or the agent's session.
    pub by: String,
    #[serde(default)]
    pub kind: ApproverKind,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct Memory {
    pub id: String,
    /// The machine that holds the memory: `local` for the daemon's own.
    pub machine: String,
    /// Where it applies, in tag form: `repo/<owner>/<name>`, `workspace/<key>`, `project/<name>`, `global`, or another `kind/value`.
    pub scope: String,
    pub title: String,
    pub body: String,
    pub kind: String,
    pub status: String,
    /// Globs relative to the repository root. Only a `repo/` scope has them; empty means the whole repository.
    pub paths: Vec<String>,
    pub tags: Vec<String>,
    pub cites: Vec<Cite>,
    pub author: Author,
    /// Private keeps it out of the lists of users other than `author.user`.
    pub visibility: Visibility,
    /// Client-defined data, stored and returned as-is.
    pub props: Map<String, Value>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub retired: Option<Retired>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub approved: Option<Approval>,
    /// From the feedback: accurate +1, wrong -2, outdated -1, any other verdict 0.
    pub score: i64,
    pub created_at: Timestamp,
    pub updated_at: Timestamp,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct Link {
    pub id: String,
    /// What the link means, in an open vocabulary: source, evidence_for, replaces, merges, proposes_change_to, contradicts, see_also.
    pub rel: String,
    pub kind: LinkKind,
    pub target: String,
    /// The document of a Drive link.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub path: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub by: String,
    pub created_at: Timestamp,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct NewLink {
    pub rel: String,
    pub kind: LinkKind,
    pub target: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub path: String,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct Feedback {
    pub id: String,
    pub verdict: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub note: String,
    pub by_kind: AuthorKind,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub by: String,
    pub created_at: Timestamp,
    /// The use it answers: a recall, search or show that returned the memory (`memory.uses`).
    #[serde(rename = "use", default, skip_serializing_if = "String::is_empty")]
    pub use_id: String,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct NewFeedback {
    pub verdict: String,
    pub note: String,
    pub by_kind: AuthorKind,
    pub by: String,
    /// A use of this memory, or empty.
    pub use_id: String,
}

/// One change to a memory: the values its fields had before, so the change can be undone.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct Revision {
    pub rev: u32,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub by: String,
    /// The changed fields with their old values. `links_added` holds the ids of links the change added and `links_removed` the links it removed.
    pub before: Map<String, Value>,
    pub created_at: Timestamp,
}

#[derive(Clone, Debug, PartialEq)]
pub struct NewMemory {
    pub scope: String,
    pub title: String,
    pub body: String,
    pub kind: String,
    pub status: String,
    pub paths: Vec<String>,
    pub tags: Vec<String>,
    pub cites: Vec<Cite>,
    pub links: Vec<NewLink>,
    pub author: Author,
    pub visibility: Visibility,
    pub props: Map<String, Value>,
}

/// A change to a memory. Every field left `None` or empty stays as it is.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct MemoryUpdate {
    pub scope: Option<String>,
    pub title: Option<String>,
    pub body: Option<String>,
    pub kind: Option<String>,
    pub status: Option<String>,
    pub visibility: Option<Visibility>,
    pub paths: Option<Vec<String>>,
    pub add_tags: Vec<String>,
    pub remove_tags: Vec<String>,
    pub cites: Option<Vec<Cite>>,
    pub add_links: Vec<NewLink>,
    /// Link ids.
    pub remove_links: Vec<String>,
    /// Keys merge; a null value removes a key.
    pub props: Option<Map<String, Value>>,
}

impl MemoryUpdate {
    pub fn is_empty(&self) -> bool {
        *self == MemoryUpdate::default()
    }
}

/// Filters of a list; they narrow together.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct ListFilter {
    pub ids: Vec<String>,
    /// One scope, or `kind/*` for every scope of a kind (`repo/*`).
    pub scope: Option<String>,
    /// A tag the memory carries, that `tag_repos` lists the memory's `repo/` scope under, or that is the memory's scope.
    pub tag: Option<String>,
    /// The repositories tagged with `tag` on this machine.
    pub tag_repos: Vec<String>,
    pub kind: Option<String>,
    /// None means every status.
    pub status: Option<String>,
    pub author_kind: Option<AuthorKind>,
    /// A file path, relative to the repository root, that one of the memory's globs must match. A memory with no globs covers every path.
    pub path: Option<String>,
    pub score_below: Option<i64>,
    pub approved: Option<bool>,
    /// The user whose lists these are: other users' private memories are left out. None leaves every memory in.
    pub viewer: Option<String>,
    /// Only the memories this user owns (`author_user`, compared exactly), shared and private alike.
    pub owner: Option<String>,
    /// 0 means no limit.
    pub limit: usize,
}

/// What a copy of a memory outside its store keeps to answer a list: a hub's cache of an offline machine.
#[derive(Clone, Copy, Debug)]
pub struct Listed<'a> {
    pub id: &'a str,
    pub scope: &'a str,
    pub kind: &'a str,
    pub status: &'a str,
    pub author_kind: AuthorKind,
    pub author_user: &'a str,
    pub visibility: Visibility,
    pub tags: &'a [String],
    pub paths: &'a [String],
    pub score: i64,
    pub approved: bool,
}

impl ListFilter {
    /// Whether the store's list would return this memory, the limit aside. It must agree with `MemoryStore::list`, whose
    /// SQL compares text columns with `COLLATE NOCASE` (ASCII only) and the viewer exactly.
    pub fn admits(&self, memory: &Listed) -> bool {
        let same = |want: &Option<String>, have: &str| want.as_deref().is_none_or(|want| want.is_empty() || want.eq_ignore_ascii_case(have));
        let tag = self.tag.as_deref().map(str::trim).filter(|t| !t.is_empty());
        (self.ids.is_empty() || self.ids.iter().any(|id| id == memory.id))
            && self.scope.as_deref().is_none_or(|want| want.is_empty() || scope_matches(want, memory.scope))
            && same(&self.kind, memory.kind)
            && same(&self.status, memory.status)
            && self.author_kind.is_none_or(|kind| kind == memory.author_kind)
            && tag.is_none_or(|tag| {
                memory.tags.iter().any(|t| t.eq_ignore_ascii_case(tag)) || memory.scope.eq_ignore_ascii_case(tag) || self.tag_repos.iter().any(|r| repo_scope(r).eq_ignore_ascii_case(memory.scope))
            })
            && self.viewer.as_deref().is_none_or(|viewer| memory.visibility == Visibility::Shared || memory.author_user == viewer)
            && self.owner.as_deref().is_none_or(|owner| memory.author_user == owner)
            && self.score_below.is_none_or(|below| memory.score < below)
            && self.approved.is_none_or(|want| want == memory.approved)
            && self.path.as_deref().is_none_or(|path| crate::covers(memory.paths, path))
    }
}

/// The scope of a repository's memories.
pub fn repo_scope(repo: &str) -> String {
    format!("{REPO_KIND}/{repo}")
}

const REPO_KIND: &str = "repo";
const WORKSPACE_KIND: &str = "workspace";
const PROJECT_KIND: &str = "project";
/// A person's own memories, about them rather than a repo: `user/<name>`, the name as `user.show` gives it.
pub const USER_KIND: &str = "user";
const GLOBAL: &str = "global";

/// The personal scope of `user`.
pub fn user_scope(user: &str) -> String {
    format!("{USER_KIND}/{user}")
}

/// The text of a scope before its first `/`, or all of it for `global`.
pub fn scope_kind(scope: &str) -> &str {
    scope.split_once('/').map_or(scope, |(kind, _)| kind)
}

/// Checks a scope and returns it trimmed. Known kinds are validated; any other `kind/value` is kept as given.
pub fn parse_scope(text: &str) -> Result<String, MemoryError> {
    let scope = text.trim();
    let invalid = |why: &str| MemoryError::Invalid(format!("scope {scope:?} {why}: use repo/<owner>/<name>, workspace/<key>, project/<name>, user/<name> or global"));
    if scope.chars().any(char::is_control) || scope.len() > 200 {
        return Err(invalid("has a control character or is longer than 200 characters"));
    }
    if scope == GLOBAL {
        return Ok(scope.to_owned());
    }
    let Some((kind, value)) = scope.split_once('/') else { return Err(invalid("is not kind/value")) };
    if kind.is_empty() || kind.chars().any(char::is_whitespace) {
        return Err(invalid("has no kind before the first /"));
    }
    match kind {
        REPO_KIND => {
            let mut parts = value.split('/');
            match (parts.next(), parts.next(), parts.next()) {
                (Some(owner), Some(name), None) if !owner.is_empty() && !name.is_empty() && !value.chars().any(char::is_whitespace) => {}
                _ => return Err(invalid("needs a repository as owner/name")),
            }
        }
        WORKSPACE_KIND if value.is_empty() => return Err(invalid("needs a workspace key")),
        PROJECT_KIND if value.is_empty() || value.contains('/') => return Err(invalid("needs a project name without a /")),
        USER_KIND if value.is_empty() || value.contains('/') => return Err(invalid("needs a user name without a /")),
        _ if value.is_empty() => return Err(invalid("has no value after the /")),
        _ => {}
    }
    Ok(scope.to_owned())
}

/// A scope filter: one scope, or `kind/*` for every scope of that kind. ASCII case is ignored, as the store's `COLLATE NOCASE` does.
fn scope_matches(want: &str, have: &str) -> bool {
    match want.strip_suffix('*').filter(|prefix| prefix.ends_with('/')) {
        Some(prefix) => have.len() >= prefix.len() && have.as_bytes()[..prefix.len()].eq_ignore_ascii_case(prefix.as_bytes()),
        None => want.eq_ignore_ascii_case(have),
    }
}

/// A write as events report it.
#[derive(Clone, Debug, PartialEq)]
pub enum Change {
    Created(Memory),
    Updated(Memory),
    Deleted(Memory),
}

#[derive(Debug, thiserror::Error)]
pub enum MemoryError {
    #[error("{0}")]
    NotFound(String),
    #[error("{0}")]
    Invalid(String),
    #[error("{0} looks like it holds a secret ({1}); memories travel between machines and agents, so they never hold one")]
    SecretSuspected(String, &'static str),
    #[error("database is newer than this ktrl; update ktrl")]
    TooNew { found: u32, known: u32 },
    #[error("database error: {0}")]
    Db(#[from] rusqlite::Error),
}

/// The op that returned a memory to someone.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "lowercase")]
pub enum UseOp {
    Recall,
    Search,
    Show,
}

impl UseOp {
    pub(crate) fn parse(text: &str) -> Option<Self> {
        match text {
            "recall" => Some(UseOp::Recall),
            "search" => Some(UseOp::Search),
            "show" => Some(UseOp::Show),
            _ => None,
        }
    }

    pub fn as_str(self) -> &'static str {
        match self {
            UseOp::Recall => "recall",
            UseOp::Search => "search",
            UseOp::Show => "show",
        }
    }
}

/// One memory that one call returned, to record.
#[derive(Clone, Debug)]
pub struct NewUse {
    pub memory_id: String,
    pub op: UseOp,
    /// The calling session as this machine names it: a bare id for its own, `<machine>/<id>` for another machine's. Empty for a
    /// caller that is no session.
    pub session: String,
    pub repo: String,
    pub workspace: String,
    /// What the call asked and how the memory placed: query, paths, tags, rank, hits.
    pub context: Value,
}

/// How often calls returned a memory. The counts outlive the use rows, which are pruned.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct UseCounts {
    pub recall: u64,
    pub search: u64,
    pub show: u64,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct Usage {
    /// Every recall, search and show that returned it.
    pub recalled_count: u64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub last_recalled_at: Option<Timestamp>,
    pub uses: UseCounts,
}

/// One call that returned a memory, as `memory.uses` lists it.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct MemoryUse {
    pub id: String,
    pub memory_id: String,
    pub op: UseOp,
    /// The calling session: a bare id for one of this machine's, `<machine>/<id>` for another machine's. Empty for a caller
    /// that is no session.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub session: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub repo: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub workspace: String,
    /// What the call asked and how the memory placed: query, paths, tags, rank, hits.
    pub context: Value,
    pub created_at: Timestamp,
    /// The verdicts of the feedback that names this use, oldest first: `used` when the memory helped.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub acted: Vec<String>,
}
