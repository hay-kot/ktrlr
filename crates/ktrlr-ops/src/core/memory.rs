//! Repository memories: lessons learned that people and agents add, scoped to a repo, workspace or project (or to everything) and, for a repo, to path globs, with links to
//! other records, feedback and history. ktrlr ships the primitive and no policy: every caller may use every op, and a
//! workflow builds review rules on top of `status`, links, authorship, revisions and the `memories` events.

use crate::invalid;
use clap::Args;
use ktrlr_proto::RpcError;
use memories::{AuthorKind, Cite, Feedback, Link, LinkKind, Memory, MemoryUse, Revision, Timestamp, Usage, Visibility};
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};

use crate::core::machines::MachineStatus;
use crate::core::tasks::parse_props;
use crate::{Effect, Layer, Op, Spec, Validate};

pub const TOOLSET: &str = "memories";
pub const DEFAULT_LIST_LIMIT: usize = 50;
pub const MAX_LIST_LIMIT: usize = 500;
/// `machine` on the ops that read: every machine.
pub const ALL_MACHINES: &str = "all";

/// A link as an op takes it. On the command line: `REL:KIND:TARGET`, and for a Drive document `REL:drive:PROJECT@PATH`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct LinkIn {
    /// What the link means: source, evidence_for, replaces, merges, proposes_change_to, contradicts, see_also, or a word of your own.
    pub rel: String,
    pub kind: LinkKind,
    /// The record's id, with its machine for another machine's (`box/mem-1a2b3c4d`, `box/t-1a2b`); a Drive project id (`box/drive/owner/repo`); owner/repo#123 for a pull request; or a URL.
    pub target: String,
    /// The document of a Drive link, relative to its project.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub path: String,
}

pub fn parse_link(text: &str) -> Result<LinkIn, String> {
    let mut parts = text.splitn(3, ':');
    let (Some(rel), Some(kind), Some(rest)) = (parts.next(), parts.next(), parts.next()) else {
        return Err("a link is REL:KIND:TARGET, for example source:pr:hay-kot/ktrlr#181".into());
    };
    let kind: LinkKind = serde_json::from_value(Value::String(kind.trim().to_lowercase())).map_err(|_| format!("{kind:?} is no link kind: memory, task, review, session, drive, pr or url"))?;
    let (target, path) = match kind {
        LinkKind::Drive => rest.rsplit_once('@').map(|(t, p)| (t.to_owned(), p.to_owned())).ok_or("a drive link is REL:drive:PROJECT@PATH")?,
        _ => (rest.to_owned(), String::new()),
    };
    Ok(LinkIn { rel: rel.trim().to_owned(), kind, target: target.trim().to_owned(), path: path.trim().to_owned() })
}

/// Who wrote a memory or acts on one.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct AuthorIn {
    pub kind: AuthorKind,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub agent: String,
    /// The session, with its machine for another machine's.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub session: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub user: String,
}

/// On the command line: `PATH:QUOTE`.
pub fn parse_cite(text: &str) -> Result<Cite, String> {
    let (path, quote) = text.split_once(':').ok_or("a cite is PATH:QUOTE, for example crates/x/src/lib.rs:fn main")?;
    Ok(Cite { path: path.trim().to_owned(), quote: quote.to_owned() })
}

/// One memory in a list: everything but the body, the cites and props, which `memory.show` reads.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct MemoryRow {
    pub id: String,
    pub machine: String,
    /// Where it applies: `repo/<owner>/<name>`, `workspace/<key>`, `project/<name>`, `global`, or another `kind/value`.
    pub scope: String,
    pub title: String,
    pub kind: String,
    pub status: String,
    pub paths: Vec<String>,
    pub tags: Vec<String>,
    pub author_kind: AuthorKind,
    /// The user the memory belongs to: its author's.
    #[serde(default)]
    pub user: String,
    pub visibility: Visibility,
    pub score: i64,
    /// A person or an agent approved it.
    #[serde(default)]
    pub approved: bool,
    pub updated_at: Timestamp,
    /// A piece of the text around the match, for a search.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub snippet: String,
    /// The memory's links, when the list asked for them.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub links: Option<Vec<Link>>,
    /// Whether a quote the memory cites is gone from its file: in the session's checkout for a recall, else in the
    /// repository's main folder on the memory's machine. Null when nothing was checked: no cites, or no folder.
    #[serde(default)]
    pub stale: Option<bool>,
    /// How often a recall, search or show returned it on its machine, and when last. Zero on a row a hub keeps for a machine that is offline.
    #[serde(default, flatten)]
    pub usage: Usage,
    /// The use this call recorded (`box/mu-1a2b3c4d`), for a recall or a search: give it to memory.feedback with
    /// verdict used when the memory helped.
    #[serde(rename = "use", default, skip_serializing_if = "Option::is_none")]
    pub use_id: Option<String>,
}

impl MemoryRow {
    pub fn of(memory: Memory) -> Self {
        MemoryRow {
            id: memory.id,
            machine: memory.machine,
            scope: memory.scope,
            title: memory.title,
            kind: memory.kind,
            status: memory.status,
            paths: memory.paths,
            tags: memory.tags,
            author_kind: memory.author.kind,
            user: memory.author.user,
            visibility: memory.visibility,
            score: memory.score,
            approved: memory.approved.is_some(),
            updated_at: memory.updated_at,
            snippet: String::new(),
            links: None,
            stale: None,
            usage: Usage::default(),
            use_id: None,
        }
    }
}

// ---- memory.add ----

#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema, Args)]
pub struct MemoryAddIn {
    /// One line: what an agent sees in a recall. At most 120 characters.
    #[arg(index = 1)]
    pub title: String,
    /// The lesson, in Markdown. At most 2000 characters; link a Drive document for more.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[arg(long)]
    pub body: Option<String>,
    /// What sort of memory it is: lesson (default), hazard, convention, fact, pr, or a word of your own.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[arg(long)]
    pub kind: Option<String>,
    /// active (default), proposed, retired, or a word a workflow uses. Recall reads active memories.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[arg(long)]
    pub status: Option<String>,
    /// shared (default) lists it for everyone; private only in its author's user's lists. A preference that keeps your own
    /// notes out of a co-worker's lists, not a lock: anyone can still read it by id.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[arg(long, value_enum)]
    pub visibility: Option<Visibility>,
    /// The user a copy keeps as its owner. memory.copy fills it in.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[arg(skip)]
    pub owner: Option<String>,
    /// The machine to keep it on: local, or a machine's name from machine.list. Default: local, the daemon's own machine.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[arg(long)]
    pub machine: Option<String>,
    /// Where it applies: `repo/<owner>/<name>`, `workspace/<key>`, `project/<name>`, `user/<name>` (about a person, in no repo) or `global`. A bare `user` is the author's own `user/<name>`. Any other `kind/value` is kept as given. Default: the calling session's `repo/<its repo>`, or a chat's `workspace/<key>`; with neither, the add is refused.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[arg(long)]
    pub scope: Option<String>,
    /// A glob of the files it is about, relative to the repository root (`crates/ktrlr-daemon/src/machines/**`). Repeat for more. Only a `repo/` scope takes globs; none means the whole repository.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    #[arg(long = "path", value_name = "GLOB")]
    pub paths: Vec<String>,
    /// A tag. Repeat for more. Tags compare case-insensitively, are at most 40 characters and cannot contain commas.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    #[arg(long = "tag")]
    pub tags: Vec<String>,
    /// A line of code it rests on, as PATH:QUOTE. Repeat for more. Recall marks the memory stale when the quote is gone from the file.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    #[arg(long = "cite", value_name = "PATH:QUOTE", value_parser = parse_cite)]
    pub cites: Vec<Cite>,
    /// A link to another record, as REL:KIND:TARGET (`source:pr:hay-kot/ktrlr#181`, `see_also:memory:box/mem-1a2b3c4d`, `source:drive:local/drive/hay-kot/ktrlr@plans/x.md`). Repeat for more.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    #[arg(long = "link", value_name = "REL:KIND:TARGET", value_parser = parse_link)]
    pub links: Vec<LinkIn>,
    /// Client-defined data, stored and returned as-is. Namespace your keys, for example acme.confidence.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[arg(long, value_name = "JSON", value_parser = parse_props)]
    pub props: Option<Map<String, Value>>,
    /// Who acts. Default: the caller, from its KTRLR_TOKEN session, else the client's label. The hub fills it in before it sends a call to another machine.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[arg(skip)]
    pub author: Option<AuthorIn>,
}

impl Validate for MemoryAddIn {
    fn validate(&self) -> Result<(), RpcError> {
        if self.title.trim().is_empty() {
            return Err(invalid("title is empty"));
        }
        if self.machine.as_deref() == Some(ALL_MACHINES) {
            return Err(invalid("a memory is kept on one machine; name it, or leave machine out for local"));
        }
        Ok(())
    }
}

pub struct MemoryAdd;

impl Op for MemoryAdd {
    const SPEC: Spec = Spec {
        name: "memory.add",
        effect: Effect::Write,
        layer: Layer::Core,
        toolset: TOOLSET,
        summary: "Add a memory: a lesson learned about a repository",
        guidance: "Add one memory and answer with it. Keep the title to one line an agent can act on, and the body to a few sentences; link a Drive document for more. \
                   scope says where it applies: repo/<owner>/<name>, workspace/<key>, project/<name> or global (any other kind/value is kept as given). Without it, the calling session's repo is the scope, or a chat's workspace; with neither, the add is refused. \
                   paths scope a repo memory to files (globs relative to the repository root), so a recall for a change under them finds it first; other scopes take none. \
                   cites name lines it rests on (PATH:QUOTE); a recall marks it stale when a quote is gone. \
                   visibility private keeps it out of other users' lists, for a preference of your own; it is no lock, and anyone can read it by id. \
                   links point at what it came from or relates to: a pull request, a review, a task, a session, a Drive document or another memory, on any machine. \
                   The author comes from the caller: an agent session's token makes it an agent's memory. \
                   A memory never holds a secret: one that looks like it holds a key, a token or a password is refused. \
                   machine keeps it on that machine (default local); a memory stays on its machine and every list reads every machine.",
    };
    type In = MemoryAddIn;
    type Out = Memory;
}

/// Who a read is for, when a hub forwards it to the memory's machine: that machine cannot see the hub's caller, so the hub
/// names it, and the machine records the use under it. A client leaves it out; a session calling here is its own caller.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct UsedBy {
    /// The calling session as the memory's machine keeps it: `<machine id>/<id>`, for a session of the hub.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub session: String,
    /// The session's repository, as owner/name.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub repo: String,
    /// A chat's workspace.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub workspace: String,
}

// ---- memory.show ----

#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema, Args)]
pub struct MemoryShowIn {
    /// The memory's id. A memory of another machine has its machine's name first (`box/mem-1a2b3c4d`).
    #[arg(index = 1)]
    pub id: String,
    /// Set by a hub that forwards the call: the session the show is for.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[arg(skip)]
    pub used_by: Option<UsedBy>,
    /// Read it without recording a use: a person looking it over, as the Memories page does, is not a memory that helped work.
    #[serde(default, skip_serializing_if = "crate::core::tasks::is_false")]
    #[arg(long)]
    pub quiet: bool,
}

impl Validate for MemoryShowIn {
    fn validate(&self) -> Result<(), RpcError> {
        if self.id.trim().is_empty() {
            return Err(invalid("give the memory's id"));
        }
        Ok(())
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema, Args)]
pub struct MemoryIdIn {
    /// The memory's id. A memory of another machine has its machine's name first (`box/mem-1a2b3c4d`).
    #[arg(index = 1)]
    pub id: String,
}

impl Validate for MemoryIdIn {
    fn validate(&self) -> Result<(), RpcError> {
        if self.id.trim().is_empty() {
            return Err(invalid("give the memory's id"));
        }
        Ok(())
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
pub struct MemoryShowOut {
    pub memory: Memory,
    /// Oldest first.
    pub links: Vec<Link>,
    /// Oldest first.
    pub feedback: Vec<Feedback>,
    /// How many revisions `memory.revisions` lists.
    pub revisions: usize,
    /// Whether a quote it cites is gone from its file in the repository's main folder on its machine. Null when nothing
    /// was checked: no cites, not a repository's memory, or no folder of it there.
    #[serde(default)]
    pub stale: Option<bool>,
    /// How often a recall, search or show returned it on its machine, and when last.
    #[serde(default, flatten)]
    pub usage: Usage,
    /// The use this show recorded, for memory.feedback. None when the same session showed it a moment ago and this show
    /// counted as that one, and on the answer of a write.
    #[serde(rename = "use", default, skip_serializing_if = "Option::is_none")]
    pub use_id: Option<String>,
}

pub struct MemoryShow;

impl Op for MemoryShow {
    const SPEC: Spec = Spec {
        name: "memory.show",
        effect: Effect::Read,
        layer: Layer::Core,
        toolset: TOOLSET,
        summary: "Read a memory with its links and feedback",
        guidance: "Answer with the whole memory, its links and its feedback, oldest first. \
                   The id of a memory on another machine starts with its name (box/mem-1a2b3c4d); the hub reads it there.",
    };
    type In = MemoryShowIn;
    type Out = MemoryShowOut;
}

// ---- memory.list and memory.search ----

#[derive(Debug, Clone, Default, Serialize, Deserialize, JsonSchema, Args)]
pub struct MemoryFilterIn {
    /// Only this machine's memories: local, or a machine's name from machine.list. Default: every machine.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[arg(long)]
    pub machine: Option<String>,
    /// Only these memories. Repeat for more. Ids of another machine name it (`box/mem-1a2b3c4d`).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    #[arg(long = "id")]
    pub ids: Vec<String>,
    /// Only memories of this scope (`repo/owner/name`), or of every scope of a kind (`repo/*`). Case is ignored.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[arg(long)]
    pub scope: Option<String>,
    /// Only memories that carry this tag, whose `repo/` scope is a repository that carries it on their machine, or whose scope is this tag.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[arg(long)]
    pub tag: Option<String>,
    /// Only memories of this kind.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[arg(long)]
    pub kind: Option<String>,
    /// Only memories in this status, or all. Default: active.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[arg(long)]
    pub status: Option<String>,
    /// Only memories a human or an agent wrote.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[arg(long, value_enum)]
    pub author_kind: Option<AuthorKind>,
    /// Only memories whose globs cover this file, relative to the repository root. A memory with no globs covers every file.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[arg(long)]
    pub path: Option<String>,
    /// Only memories whose feedback score is below this.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[arg(long, allow_negative_numbers = true)]
    pub score_below: Option<i64>,
    /// Only memories someone approved (`true`), or only those no one did (`false`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[arg(long)]
    pub approved: Option<bool>,
    /// At most this many from each machine. Default 50, at most 500.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[arg(long)]
    pub limit: Option<usize>,
    /// Answer each memory's links too.
    #[serde(default, skip_serializing_if = "crate::core::tasks::is_false")]
    #[arg(long)]
    pub links: bool,
    /// Show other users' private memories too. Without it a list leaves out the private memories of users other than this daemon's.
    #[serde(default, skip_serializing_if = "crate::core::tasks::is_false")]
    #[arg(long)]
    pub include_private: bool,
    /// Only the memories of the user these lists are for (`user`, default the daemon's): shared and private, every scope.
    #[serde(default, skip_serializing_if = "crate::core::tasks::is_false")]
    #[arg(long)]
    pub mine: bool,
    /// The user whose lists these are. Default: the daemon's user. The hub fills it in before it asks another machine.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[arg(skip)]
    pub user: Option<String>,
}

impl MemoryFilterIn {
    fn check(&self) -> Result<(), RpcError> {
        if self.limit.is_some_and(|limit| limit == 0 || limit > MAX_LIST_LIMIT) {
            return Err(invalid(format!("limit is 1 to {MAX_LIST_LIMIT}")));
        }
        Ok(())
    }

    /// The machine named, or None for every machine.
    pub fn one_machine(&self) -> Option<&str> {
        self.machine.as_deref().filter(|m| *m != ALL_MACHINES)
    }
}

pub type MemoryListIn = MemoryFilterIn;

impl Validate for MemoryFilterIn {
    fn validate(&self) -> Result<(), RpcError> {
        self.check()
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
pub struct MemoryListOut {
    /// Local memories first, then each linked machine's, newest change first within each. Every id names its machine: `local/mem-1a2b3c4d` here, `box/mem-1a2b3c4d` on another machine.
    pub memories: Vec<MemoryRow>,
    /// Every machine the list asked, so a machine that is missing never looks like no rows.
    #[serde(default)]
    pub machines: Vec<MachineStatus>,
}

pub struct MemoryList;

impl Op for MemoryList {
    const SPEC: Spec = Spec {
        name: "memory.list",
        effect: Effect::Read,
        layer: Layer::Core,
        toolset: TOOLSET,
        summary: "List memories",
        guidance: "List active memories, newest change first, without their bodies: memory.show reads one whole. \
                   The filters narrow together. scope names one scope (repo/owner/name) or a whole kind (repo/*). status all lists every status. links answers each memory's links. \
                   The list merges every machine: each row names its machine and its id starts with the machine's name. machine narrows it to one. \
                   machines says how each machine answered. A machine that cannot answer has an error, and its rows as the hub last saw them, marked stale with as_of: they carry no links. Private memories of users other than the daemon's (user.show) are left out; include_private shows them. That is a preference, not a lock: anyone can read a memory by id. \
                   mine lists only that user's own memories, shared and private, on every machine.",
    };
    type In = MemoryListIn;
    type Out = MemoryListOut;
}

#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema, Args)]
pub struct MemorySearchIn {
    /// The words to find in titles and bodies. Every word must match.
    #[arg(index = 1)]
    pub query: String,
    #[serde(flatten)]
    #[command(flatten)]
    pub filter: MemoryFilterIn,
    /// Set by a hub that forwards the call: the session the search is for.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[arg(skip)]
    pub used_by: Option<UsedBy>,
}

impl Validate for MemorySearchIn {
    fn validate(&self) -> Result<(), RpcError> {
        if self.query.trim().is_empty() {
            return Err(invalid("the search has no words"));
        }
        self.filter.check()
    }
}

pub struct MemorySearch;

impl Op for MemorySearch {
    const SPEC: Spec = Spec {
        name: "memory.search",
        effect: Effect::Read,
        layer: Layer::Core,
        toolset: TOOLSET,
        summary: "Search memories by their words",
        guidance: "Find active memories whose title or body hold every word, best match first on each machine, each with a snippet. \
                   The list filters apply, other users' private memories left out as in memory.list. Every machine is searched unless machine names one.",
    };
    type In = MemorySearchIn;
    type Out = MemoryListOut;
}

// ---- memory.edit ----

#[derive(Debug, Clone, Default, Serialize, Deserialize, JsonSchema, Args)]
pub struct MemoryEditIn {
    /// The memory's id. A memory of another machine has its machine's name first (`box/mem-1a2b3c4d`).
    #[arg(index = 1)]
    pub id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[arg(long)]
    pub title: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[arg(long)]
    pub body: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[arg(long)]
    pub kind: Option<String>,
    /// A new status: active, proposed, or a word a workflow uses. memory.retire records why a memory retires.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[arg(long)]
    pub status: Option<String>,
    /// shared (default) lists it for everyone; private only in its author's user's lists. A preference that keeps your own
    /// notes out of a co-worker's lists, not a lock: anyone can still read it by id.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[arg(long, value_enum)]
    pub visibility: Option<Visibility>,
    /// A new scope, as memory.add takes it. A memory with globs keeps a `repo/` scope unless the same change drops the globs.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[arg(long)]
    pub scope: Option<String>,
    /// The globs after the change: they replace the memory's. Repeat for more.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[arg(long = "path", value_name = "GLOB", num_args = 1)]
    pub paths: Option<Vec<String>>,
    /// Remove every glob, so the memory covers the whole repository.
    #[serde(default, skip_serializing_if = "crate::core::tasks::is_false")]
    #[arg(long)]
    pub clear_paths: bool,
    /// A tag to add. Repeat for more.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    #[arg(long = "add-tag")]
    pub add_tag: Vec<String>,
    /// A tag to remove, after the adds. Repeat for more.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    #[arg(long = "remove-tag")]
    pub remove_tag: Vec<String>,
    /// The cites after the change, as PATH:QUOTE: they replace the memory's. Repeat for more.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[arg(long = "cite", value_name = "PATH:QUOTE", value_parser = parse_cite, num_args = 1)]
    pub cites: Option<Vec<Cite>>,
    /// Remove every cite.
    #[serde(default, skip_serializing_if = "crate::core::tasks::is_false")]
    #[arg(long)]
    pub clear_cites: bool,
    /// A link to add, as REL:KIND:TARGET. Repeat for more.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    #[arg(long = "add-link", value_name = "REL:KIND:TARGET", value_parser = parse_link)]
    pub add_link: Vec<LinkIn>,
    /// The id of a link to remove (`ml-1a2b3c4d`, from memory.show). Repeat for more.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    #[arg(long = "remove-link")]
    pub remove_link: Vec<String>,
    /// Client-defined data. Keys merge and a null value removes a key.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[arg(long, value_name = "JSON", value_parser = parse_props)]
    pub props: Option<Map<String, Value>>,
    /// Undo every revision from this one on, as one new revision. Give it alone.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[arg(long)]
    pub revert_to: Option<u32>,
    /// Who acts. Default: the caller, from its KTRLR_TOKEN session, else the client's label. The hub fills it in before it sends a call to another machine.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[arg(skip)]
    pub author: Option<AuthorIn>,
}

impl MemoryEditIn {
    fn changes_something(&self) -> bool {
        let MemoryEditIn { id: _, revert_to: _, author: _, title, body, kind, status, visibility, scope, paths, clear_paths, add_tag, remove_tag, cites, clear_cites, add_link, remove_link, props } =
            self;
        [title, body, kind, status, scope].iter().any(|v| v.is_some())
            || visibility.is_some()
            || paths.is_some()
            || *clear_paths
            || !add_tag.is_empty()
            || !remove_tag.is_empty()
            || cites.is_some()
            || *clear_cites
            || !add_link.is_empty()
            || !remove_link.is_empty()
            || props.is_some()
    }
}

impl Validate for MemoryEditIn {
    fn validate(&self) -> Result<(), RpcError> {
        if self.id.trim().is_empty() {
            return Err(invalid("give the memory's id"));
        }
        match (self.revert_to.is_some(), self.changes_something()) {
            (true, true) => Err(invalid("revert_to undoes revisions; give it alone")),
            (false, false) => Err(invalid("give a field to change, or revert_to")),
            _ if self.clear_paths && self.paths.is_some() => Err(invalid("give paths or clear_paths, not both")),
            _ if self.clear_cites && self.cites.is_some() => Err(invalid("give cites or clear_cites, not both")),
            _ => Ok(()),
        }
    }
}

pub struct MemoryEdit;

impl Op for MemoryEdit {
    const SPEC: Spec = Spec {
        name: "memory.edit",
        effect: Effect::Write,
        layer: Layer::Core,
        toolset: TOOLSET,
        summary: "Change a memory",
        guidance: "Change the fields given and answer with the memory. paths and cites replace the memory's; tags and links are added and removed one by one. \
                   Every change is a revision with the old values (memory.revisions); revert_to undoes the revisions from that one on, as one new revision. \
                   Any caller may change any memory: a workflow that wants a review first adds a proposed memory with a proposes_change_to link instead.",
    };
    type In = MemoryEditIn;
    type Out = Memory;
}

// ---- memory.retire, memory.restore, memory.delete ----

#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema, Args)]
pub struct MemoryRetireIn {
    /// The memory's id. A memory of another machine has its machine's name first (`box/mem-1a2b3c4d`).
    #[arg(index = 1)]
    pub id: String,
    /// Why it no longer holds.
    #[arg(long)]
    pub reason: String,
    /// The memory that takes its place, which gets a replaces link to this one. It must be on the same machine.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[arg(long)]
    pub replaced_by: Option<String>,
    /// Who acts. Default: the caller, from its KTRLR_TOKEN session, else the client's label. The hub fills it in before it sends a call to another machine.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[arg(skip)]
    pub author: Option<AuthorIn>,
}

impl Validate for MemoryRetireIn {
    fn validate(&self) -> Result<(), RpcError> {
        if self.id.trim().is_empty() {
            return Err(invalid("give the memory's id"));
        }
        if self.reason.trim().is_empty() {
            return Err(invalid("give a reason to retire the memory"));
        }
        Ok(())
    }
}

pub struct MemoryRetire;

impl Op for MemoryRetire {
    const SPEC: Spec = Spec {
        name: "memory.retire",
        effect: Effect::Write,
        layer: Layer::Core,
        toolset: TOOLSET,
        summary: "Retire a memory that no longer holds",
        guidance: "Set the memory's status to retired with the reason, and answer with it. A retired memory stays, so a review that used it as evidence still shows it, but recall and lists of active memories leave it out. \
                   replaced_by names the memory that takes its place; it gets a replaces link. memory.restore makes it active again.",
    };
    type In = MemoryRetireIn;
    type Out = Memory;
}

#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema, Args)]
pub struct MemoryRestoreIn {
    /// The memory's id. A memory of another machine has its machine's name first (`box/mem-1a2b3c4d`).
    #[arg(index = 1)]
    pub id: String,
    /// Who acts. Default: the caller, from its KTRLR_TOKEN session, else the client's label. The hub fills it in before it sends a call to another machine.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[arg(skip)]
    pub author: Option<AuthorIn>,
}

impl Validate for MemoryRestoreIn {
    fn validate(&self) -> Result<(), RpcError> {
        if self.id.trim().is_empty() {
            return Err(invalid("give the memory's id"));
        }
        Ok(())
    }
}

pub struct MemoryRestore;

impl Op for MemoryRestore {
    const SPEC: Spec = Spec {
        name: "memory.restore",
        effect: Effect::Write,
        layer: Layer::Core,
        toolset: TOOLSET,
        summary: "Make a retired memory active again",
        guidance: "Set the memory's status to active, clear why it retired, and answer with it.",
    };
    type In = MemoryRestoreIn;
    type Out = Memory;
}

#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
pub struct MemoryDeleteOut {
    pub id: String,
}

pub struct MemoryDelete;

impl Op for MemoryDelete {
    const SPEC: Spec = Spec {
        name: "memory.delete",
        effect: Effect::Write,
        layer: Layer::Core,
        toolset: TOOLSET,
        summary: "Delete a memory with its links, feedback and history",
        guidance: "Remove the memory for good, with its links, feedback and revisions. Use it for a mistake or a memory that leaked something; \
                   memory.retire keeps a memory that no longer holds, so evidence that names it still resolves.",
    };
    type In = MemoryIdIn;
    type Out = MemoryDeleteOut;
}

// ---- memory.feedback and memory.revisions ----

#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema, Args)]
pub struct MemoryFeedbackIn {
    /// The memory's id. A memory of another machine has its machine's name first (`box/mem-1a2b3c4d`).
    #[arg(index = 1)]
    pub id: String,
    /// accurate, wrong or outdated (these count toward the score), used (the memory helped; it counts as a use, not toward the
    /// score), or a word of your own.
    #[arg(index = 2)]
    pub verdict: String,
    /// The use the verdict answers: the `use` id a recall, search or show of this memory answered. It must be a use of this memory, on its machine.
    #[serde(rename = "use", default, skip_serializing_if = "Option::is_none")]
    #[arg(long = "use", value_name = "USE")]
    pub use_id: Option<String>,
    /// Why.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[arg(long)]
    pub note: Option<String>,
    /// Who acts. Default: the caller, from its KTRLR_TOKEN session, else the client's label. The hub fills it in before it sends a call to another machine.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[arg(skip)]
    pub author: Option<AuthorIn>,
}

impl Validate for MemoryFeedbackIn {
    fn validate(&self) -> Result<(), RpcError> {
        if self.id.trim().is_empty() || self.verdict.trim().is_empty() {
            return Err(invalid("give the memory's id and a verdict"));
        }
        Ok(())
    }
}

pub struct MemoryFeedback;

impl Op for MemoryFeedback {
    const SPEC: Spec = Spec {
        name: "memory.feedback",
        effect: Effect::Write,
        layer: Layer::Core,
        toolset: TOOLSET,
        summary: "Say whether a memory is accurate",
        guidance: "Record a verdict on the memory and answer with it, its links and all its feedback. accurate adds 1 to the score, wrong takes 2, outdated takes 1; \
                   other verdicts are kept and do not count. Recall ranks memories with a low score lower. \
                   When a recalled, searched or shown memory helped your work, send verdict used with the use id that call answered (use): memory.uses then shows which calls led somewhere.",
    };
    type In = MemoryFeedbackIn;
    type Out = MemoryShowOut;
}

#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema, Args)]
pub struct MemoryApproveIn {
    /// The memory's id. A memory of another machine has its machine's name first (`box/mem-1a2b3c4d`).
    #[arg(index = 1)]
    pub id: String,
    /// Take the approval back.
    #[serde(default, skip_serializing_if = "crate::core::tasks::is_false")]
    #[arg(long)]
    pub remove: bool,
    /// Who acts. Default: the caller, from its KTRLR_TOKEN session, else the client's label. The hub fills it in before it sends a call to another machine.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[arg(skip)]
    pub author: Option<AuthorIn>,
}

impl Validate for MemoryApproveIn {
    fn validate(&self) -> Result<(), RpcError> {
        if self.id.trim().is_empty() {
            return Err(invalid("give the memory's id"));
        }
        Ok(())
    }
}

pub struct MemoryApprove;

impl Op for MemoryApprove {
    const SPEC: Spec = Spec {
        name: "memory.approve",
        effect: Effect::Write,
        layer: Layer::Core,
        toolset: TOOLSET,
        summary: "Approve a memory: it records who approved it, a person by name or an agent by its session",
        guidance: "Approve the memory and answer with it. The approval records who gave it: a person by name, or an agent by its session. \
                   An approved memory shows approved, and recall ranks it above unapproved ones. The approval is separate from the feedback score. remove takes the approval back.",
    };
    type In = MemoryApproveIn;
    type Out = MemoryShowOut;
}

#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
pub struct MemoryRevisionsOut {
    /// Oldest first.
    pub revisions: Vec<Revision>,
}

pub struct MemoryRevisions;

impl Op for MemoryRevisions {
    const SPEC: Spec = Spec {
        name: "memory.revisions",
        effect: Effect::Read,
        layer: Layer::Core,
        toolset: TOOLSET,
        summary: "List the changes to a memory",
        guidance: "Answer with every revision of the memory, oldest first: who changed it and the values its fields had before. \
                   memory.edit with revert_to undoes the revisions from one on.",
    };
    type In = MemoryIdIn;
    type Out = MemoryRevisionsOut;
}

// ---- memory.uses ----

pub const DEFAULT_USES_LIMIT: usize = 50;

#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema, Args)]
pub struct MemoryUsesIn {
    /// The memory's id. A memory of another machine has its machine's name first (`box/mem-1a2b3c4d`).
    #[arg(index = 1)]
    pub id: String,
    /// The most uses to answer. Default 50, at most 500.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[arg(long)]
    pub limit: Option<usize>,
    /// Uses older than this cursor: the `next` of the last call. Default: from the newest.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[arg(long)]
    pub cursor: Option<String>,
}

impl MemoryUsesIn {
    pub fn limit(&self) -> usize {
        self.limit.unwrap_or(DEFAULT_USES_LIMIT)
    }

    /// The cursor as the time and id of the last use of the page before.
    pub fn after(&self) -> Result<Option<(Timestamp, String)>, RpcError> {
        let Some(cursor) = self.cursor.as_deref().filter(|c| !c.is_empty()) else { return Ok(None) };
        let (at, id) = cursor.split_once(':').ok_or_else(|| invalid("that cursor is not one memory.uses answered"))?;
        let at = at.parse::<i64>().map_err(|_| invalid("that cursor is not one memory.uses answered"))?;
        Ok(Some((Timestamp(at), id.to_owned())))
    }
}

/// The cursor that starts the page after `last`.
pub fn uses_cursor(last: &MemoryUse) -> String {
    format!("{}:{}", last.created_at.0, last.id)
}

impl Validate for MemoryUsesIn {
    fn validate(&self) -> Result<(), RpcError> {
        if self.id.trim().is_empty() {
            return Err(invalid("give the memory's id"));
        }
        if self.limit.is_some_and(|limit| limit == 0 || limit > MAX_LIST_LIMIT) {
            return Err(invalid(format!("limit is 1 to {MAX_LIST_LIMIT}")));
        }
        self.after().map(|_| ())
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
pub struct MemoryUsesOut {
    /// Newest first. A session is machine-qualified (`local/s-1a2b`, `box/s-1a2b`); a caller that was no session has none.
    pub uses: Vec<MemoryUse>,
    /// The cursor of the next page, when there may be one.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub next: Option<String>,
}

pub struct MemoryUses;

impl Op for MemoryUses {
    const SPEC: Spec = Spec {
        name: "memory.uses",
        effect: Effect::Read,
        layer: Layer::Core,
        toolset: TOOLSET,
        summary: "List the calls that returned a memory",
        guidance: "Answer the recalls, searches and shows that returned the memory, newest first: the op, the calling session, its repo or workspace, and what the call asked. \
                   The memory's machine keeps them, also for a call from another machine. Page with limit and the next cursor of the answer.",
    };
    type In = MemoryUsesIn;
    type Out = MemoryUsesOut;
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn links_and_cites_parse_from_the_command_line() {
        assert_eq!(parse_link("source:pr:hay-kot/ktrlr#181").unwrap(), LinkIn { rel: "source".into(), kind: LinkKind::Pr, target: "hay-kot/ktrlr#181".into(), path: String::new() });
        assert_eq!(parse_link("see_also:url:https://example.com/a:b").unwrap().target, "https://example.com/a:b");
        let drive = parse_link("source:drive:local/drive/hay-kot/ktrlr@plans/x.md").unwrap();
        assert_eq!((drive.target.as_str(), drive.path.as_str()), ("local/drive/hay-kot/ktrlr", "plans/x.md"));
        assert!(parse_link("source:drive:local/drive/x").is_err());
        assert!(parse_link("source:thing:x").is_err());
        assert!(parse_link("source").is_err());
        assert_eq!(parse_cite("src/a.rs:fn main() {").unwrap(), Cite { path: "src/a.rs".into(), quote: "fn main() {".into() });
        assert!(parse_cite("src/a.rs").is_err());
    }

    fn add(title: &str, machine: Option<&str>) -> MemoryAddIn {
        MemoryAddIn {
            title: title.into(),
            body: None,
            kind: None,
            status: None,
            visibility: None,
            owner: None,
            machine: machine.map(Into::into),
            scope: None,
            paths: Vec::new(),
            tags: Vec::new(),
            cites: Vec::new(),
            links: Vec::new(),
            props: None,
            author: None,
        }
    }

    #[test]
    fn an_add_needs_a_title_and_one_machine() {
        assert!(add("Run cargo through just", None).validate().is_ok());
        assert!(add("Run cargo through just", Some("box")).validate().is_ok());
        assert!(add("  ", None).validate().is_err());
        assert!(add("Run cargo through just", Some(ALL_MACHINES)).validate().is_err());
    }

    #[test]
    fn ops_on_one_memory_need_its_id() {
        let blank = "  ".to_owned();
        let id = "box/mem-1a2b3c4d".to_owned();
        for id in [&id, &blank] {
            let ok = !id.trim().is_empty();
            assert_eq!(MemoryShowIn { id: id.clone(), used_by: None, quiet: false }.validate().is_ok(), ok);
            assert_eq!(MemoryIdIn { id: id.clone() }.validate().is_ok(), ok);
            assert_eq!(MemoryRestoreIn { id: id.clone(), author: None }.validate().is_ok(), ok);
            assert_eq!(MemoryApproveIn { id: id.clone(), remove: false, author: None }.validate().is_ok(), ok);
        }
    }

    #[test]
    fn a_retire_needs_an_id_and_a_reason() {
        let retire = |id: &str, reason: &str| MemoryRetireIn { id: id.into(), reason: reason.into(), replaced_by: None, author: None }.validate();
        assert!(retire("mem-1", "the flag is gone").is_ok());
        assert!(retire(" ", "the flag is gone").is_err());
        assert!(retire("mem-1", " ").is_err());
    }

    #[test]
    fn feedback_needs_an_id_and_a_verdict() {
        let feedback = |id: &str, verdict: &str| MemoryFeedbackIn { id: id.into(), verdict: verdict.into(), use_id: None, note: None, author: None }.validate();
        assert!(feedback("mem-1", "accurate").is_ok());
        assert!(feedback(" ", "accurate").is_err());
        assert!(feedback("mem-1", " ").is_err());
    }

    #[test]
    fn a_copy_needs_an_id_and_a_machine() {
        let copy = |id: &str, to: &str| MemoryCopyIn { id: id.into(), to: to.into(), author: None }.validate();
        assert!(copy("mem-1", "box").is_ok());
        assert!(copy(" ", "box").is_err());
        assert!(copy("mem-1", " ").is_err());
    }

    #[test]
    fn list_limits_run_from_one_to_the_max() {
        let filter = |limit: Option<usize>| MemoryFilterIn { limit, ..Default::default() };
        for (limit, ok) in [(None, true), (Some(1), true), (Some(MAX_LIST_LIMIT), true), (Some(0), false), (Some(MAX_LIST_LIMIT + 1), false)] {
            assert_eq!(filter(limit).validate().is_ok(), ok, "limit {limit:?}");
            let search = MemorySearchIn { query: "cargo".into(), filter: filter(limit), used_by: None };
            assert_eq!(search.validate().is_ok(), ok, "search limit {limit:?}");
            let graph = MemoryGraphIn { filter: filter(limit), ..Default::default() };
            assert_eq!(graph.validate().is_ok(), ok, "graph limit {limit:?}");
        }
        assert!(MemorySearchIn { query: " ".into(), filter: filter(None), used_by: None }.validate().is_err());
    }

    #[test]
    fn one_machine_is_none_for_every_machine() {
        let filter = |machine: Option<&str>| MemoryFilterIn { machine: machine.map(Into::into), ..Default::default() };
        assert_eq!(filter(None).one_machine(), None);
        assert_eq!(filter(Some(ALL_MACHINES)).one_machine(), None);
        assert_eq!(filter(Some("box")).one_machine(), Some("box"));
    }

    #[test]
    fn every_edit_field_counts_as_a_change() {
        let id = || "mem-1".to_owned();
        let link = LinkIn { rel: "see_also".into(), kind: LinkKind::Url, target: "https://example.com".into(), path: String::new() };
        let edits = [
            MemoryEditIn { title: Some("t".into()), ..Default::default() },
            MemoryEditIn { body: Some("b".into()), ..Default::default() },
            MemoryEditIn { kind: Some("hazard".into()), ..Default::default() },
            MemoryEditIn { status: Some("proposed".into()), ..Default::default() },
            MemoryEditIn { scope: Some("global".into()), ..Default::default() },
            MemoryEditIn { visibility: Some(Visibility::Private), ..Default::default() },
            MemoryEditIn { paths: Some(vec!["src/**".into()]), ..Default::default() },
            MemoryEditIn { clear_paths: true, ..Default::default() },
            MemoryEditIn { add_tag: vec!["ci".into()], ..Default::default() },
            MemoryEditIn { remove_tag: vec!["ci".into()], ..Default::default() },
            MemoryEditIn { cites: Some(vec![Cite { path: "a.rs".into(), quote: "fn a".into() }]), ..Default::default() },
            MemoryEditIn { clear_cites: true, ..Default::default() },
            MemoryEditIn { add_link: vec![link], ..Default::default() },
            MemoryEditIn { remove_link: vec!["ml-1".into()], ..Default::default() },
            MemoryEditIn { props: Some(Map::new()), ..Default::default() },
        ];
        for edit in edits {
            let edit = MemoryEditIn { id: id(), ..edit };
            assert!(edit.changes_something(), "{edit:?}");
            assert!(edit.validate().is_ok(), "{edit:?}");
            assert!(MemoryEditIn { revert_to: Some(1), ..edit.clone() }.validate().is_err(), "revert_to with {edit:?}");
        }
        assert!(!MemoryEditIn { id: id(), revert_to: Some(1), ..Default::default() }.changes_something());
    }

    #[test]
    fn an_edit_takes_one_change_set_or_a_revert() {
        let id = || "mem-1".to_owned();
        assert!(MemoryEditIn { id: id(), revert_to: Some(1), ..Default::default() }.validate().is_ok());
        assert!(MemoryEditIn { id: id(), ..Default::default() }.validate().is_err());
        assert!(MemoryEditIn { id: " ".into(), title: Some("t".into()), ..Default::default() }.validate().is_err());
        assert!(MemoryEditIn { id: id(), clear_paths: true, paths: Some(vec![]), ..Default::default() }.validate().is_err());
        assert!(MemoryEditIn { id: id(), clear_cites: true, cites: Some(vec![]), ..Default::default() }.validate().is_err());
    }

    fn uses(limit: Option<usize>, cursor: Option<&str>) -> MemoryUsesIn {
        MemoryUsesIn { id: "mem-1".into(), limit, cursor: cursor.map(Into::into) }
    }

    #[test]
    fn memory_uses_pages_with_the_cursor_it_answers() {
        assert_eq!(uses(None, None).limit(), DEFAULT_USES_LIMIT);
        assert_eq!(uses(Some(7), None).limit(), 7);
        let last = MemoryUse {
            id: "mu-1a2b3c4d".into(),
            memory_id: "mem-1".into(),
            op: memories::UseOp::Recall,
            session: String::new(),
            repo: String::new(),
            workspace: String::new(),
            context: Value::Null,
            created_at: Timestamp(1_765_000_000),
            acted: Vec::new(),
        };
        let cursor = uses_cursor(&last);
        assert_eq!(uses(None, Some(&cursor)).after().unwrap(), Some((Timestamp(1_765_000_000), "mu-1a2b3c4d".to_owned())));
        assert_eq!(uses(None, None).after().unwrap(), None);
        assert_eq!(uses(None, Some("")).after().unwrap(), None);
        assert!(uses(None, Some("mu-1")).after().is_err());
        assert!(uses(None, Some("soon:mu-1")).after().is_err());
    }

    #[test]
    fn memory_uses_checks_its_id_limit_and_cursor() {
        for (limit, ok) in [(None, true), (Some(1), true), (Some(MAX_LIST_LIMIT), true), (Some(0), false), (Some(MAX_LIST_LIMIT + 1), false)] {
            assert_eq!(uses(limit, None).validate().is_ok(), ok, "limit {limit:?}");
        }
        assert!(uses(None, Some("soon:mu-1")).validate().is_err());
        assert!(MemoryUsesIn { id: " ".into(), limit: None, cursor: None }.validate().is_err());
    }

    #[test]
    fn graph_depth_runs_from_one_to_the_max() {
        let graph = |depth: Option<u32>| MemoryGraphIn { depth, ..Default::default() };
        for (depth, ok) in [(None, true), (Some(1), true), (Some(MAX_GRAPH_DEPTH), true), (Some(0), false), (Some(MAX_GRAPH_DEPTH + 1), false)] {
            assert_eq!(graph(depth).validate().is_ok(), ok, "depth {depth:?}");
        }
        assert_eq!(graph(None).depth(), DEFAULT_GRAPH_DEPTH);
        assert_eq!(graph(Some(3)).depth(), 3);
    }
}

// ---- memory.graph ----

pub const DEFAULT_GRAPH_DEPTH: u32 = 2;
pub const MAX_GRAPH_DEPTH: u32 = 3;
pub const MAX_GRAPH_NODES: usize = 500;

#[derive(Debug, Clone, Default, Serialize, Deserialize, JsonSchema, Args)]
pub struct MemoryGraphIn {
    /// The memories to start from. Repeat for more. Default: the memories the filters list.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    #[arg(long = "from")]
    pub from: Vec<String>,
    /// Follow only links with these meanings (replaces, see_also, ...). Repeat for more. Default: every link.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    #[arg(long = "rel")]
    pub rels: Vec<String>,
    /// How many links away to go, 1 to 3. Default 2.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[arg(long)]
    pub depth: Option<u32>,
    #[serde(flatten)]
    #[command(flatten)]
    pub filter: MemoryFilterIn,
}

impl Validate for MemoryGraphIn {
    fn validate(&self) -> Result<(), RpcError> {
        if self.depth.is_some_and(|depth| depth == 0 || depth > MAX_GRAPH_DEPTH) {
            return Err(invalid(format!("depth is 1 to {MAX_GRAPH_DEPTH}")));
        }
        self.filter.check()
    }
}

impl MemoryGraphIn {
    pub fn depth(&self) -> u32 {
        self.depth.unwrap_or(DEFAULT_GRAPH_DEPTH)
    }
}

/// A memory, or a record a memory links to.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct GraphNode {
    /// A memory's id; for any other record its link target.
    pub id: String,
    pub kind: LinkKind,
    /// The machine that holds it; empty for a pull request or URL.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub machine: String,
    /// A memory's title. Other records carry only kind and id.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub title: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub status: String,
    /// The document of a Drive link.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub path: String,
    /// A memory that is gone, or whose machine did not answer.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub missing: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct GraphEdge {
    pub from: String,
    pub to: String,
    pub rel: String,
    /// The link's id on the memory it starts from.
    pub link: String,
}

#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
pub struct MemoryGraphOut {
    pub nodes: Vec<GraphNode>,
    pub edges: Vec<GraphEdge>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub machines: Vec<MachineStatus>,
    /// Whether the walk stopped at 500 nodes.
    pub truncated: bool,
}

pub struct MemoryGraph;

impl Op for MemoryGraph {
    const SPEC: Spec = Spec {
        name: "memory.graph",
        effect: Effect::Read,
        layer: Layer::Core,
        toolset: TOOLSET,
        summary: "Walk the links between memories",
        guidance: "Start from memories (from, or the memories the filters list, every status) and follow their links up to depth links away, across machines. \
                   Answer the memories as nodes with their titles, the records they link to (tasks, reviews, sessions, Drive documents, pull requests, URLs) as nodes with only their kind and id, \
                   and every link as an edge. rels follows only links with those meanings. A memory that is gone or whose machine does not answer is a node with missing true. Private memories of users other than the daemon's (user.show) are left out; include_private shows them. That is a preference, not a lock: anyone can read a memory by id.",
    };
    type In = MemoryGraphIn;
    type Out = MemoryGraphOut;
}

// ---- memory.copy ----

#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema, Args)]
pub struct MemoryCopyIn {
    /// The memory to copy, with its machine for another machine's (`box/mem-1a2b3c4d`).
    #[arg(index = 1)]
    pub id: String,
    /// The machine to copy it to: local, or a machine's name from machine.list.
    #[arg(long)]
    pub to: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[arg(skip)]
    pub author: Option<AuthorIn>,
}

impl Validate for MemoryCopyIn {
    fn validate(&self) -> Result<(), RpcError> {
        if self.id.trim().is_empty() || self.to.trim().is_empty() {
            return Err(invalid("give the memory's id and the machine to copy it to"));
        }
        Ok(())
    }
}

pub struct MemoryCopy;

impl Op for MemoryCopy {
    const SPEC: Spec = Spec {
        name: "memory.copy",
        effect: Effect::Write,
        layer: Layer::Core,
        toolset: TOOLSET,
        summary: "Copy a memory to another machine",
        guidance: "Make a new memory on machine to with the memory's text, scope, paths, tags, cites, links and props, and a source link back to the original. \
                   Feedback and revisions stay with the original. Answer the copy.",
    };
    type In = MemoryCopyIn;
    type Out = Memory;
}
