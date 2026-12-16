//! What the Drive view reads from the daemon (`drive.projects`, `drive.list`,
//! `drive.read`, `drive.file`). Every call blocks, so the view runs them on the
//! background executor; tests supply their own `Backend`.

use std::collections::HashSet;

use serde_json::{Value, json};

use super::memory_data::{MemoryDetail, MemoryList, MemoryQuery};

#[derive(Clone, Debug, PartialEq)]
pub struct Project {
    /// `<machine>/drive/<project>`.
    pub id: String,
    pub machine: String,
    pub kind: ProjectKind,
    pub name: String,
    pub documents: u64,
    /// The project folder's absolute path on its own machine, as that machine's OS writes it. An older
    /// daemon sends none.
    pub root: Option<String>,
}

/// What a Drive project is for. The picker groups by it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ProjectKind {
    Repo,
    Workspace,
    Shared,
    /// The person's own: their memories from every machine, and the `personal` folder.
    Personal,
}

impl ProjectKind {
    /// A daemon that sends no kind, or one this build does not know, is read as a repo, the common case.
    fn parse(text: &str) -> ProjectKind {
        match text {
            "workspace" => ProjectKind::Workspace,
            "shared" => ProjectKind::Shared,
            "personal" => ProjectKind::Personal,
            _ => ProjectKind::Repo,
        }
    }
}

impl Project {
    fn from_json(v: &Value) -> Option<Project> {
        Some(Project {
            id: v["id"].as_str().filter(|s| !s.is_empty())?.to_owned(),
            machine: v["machine"].as_str().filter(|s| !s.is_empty())?.to_owned(),
            kind: ProjectKind::parse(v["kind"].as_str().unwrap_or_default()),
            name: v["name"].as_str().unwrap_or_default().to_owned(),
            documents: v["documents"].as_u64().unwrap_or_default(),
            root: v["root"].as_str().filter(|s| !s.is_empty()).map(str::to_owned),
        })
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Kind {
    Dir,
    Markdown,
    Html,
    /// A picture: the reader shows it and takes region comments on it.
    Image,
    Other,
}

impl Kind {
    fn parse(text: &str) -> Kind {
        match text {
            "dir" => Kind::Dir,
            "markdown" => Kind::Markdown,
            "html" => Kind::Html,
            "image" => Kind::Image,
            _ => Kind::Other,
        }
    }

    /// The word the daemon's ops use for it.
    pub fn word(self) -> &'static str {
        match self {
            Kind::Dir => "dir",
            Kind::Markdown => "markdown",
            Kind::Html => "html",
            Kind::Image => "image",
            Kind::Other => "other",
        }
    }
}

#[derive(Clone, Debug, PartialEq)]
pub struct Entry {
    /// Relative to the project, `/` between folders.
    pub path: String,
    pub kind: Kind,
    pub title: Option<String>,
    /// RFC 3339, UTC, as the daemon gives it.
    pub modified: String,
    pub tags: Vec<String>,
}

impl Entry {
    fn from_json(v: &Value) -> Option<Entry> {
        Some(Entry {
            path: v["path"].as_str().filter(|s| !s.is_empty())?.to_owned(),
            kind: Kind::parse(v["kind"].as_str().unwrap_or_default()),
            title: v["title"].as_str().map(str::to_owned),
            modified: v["modified"].as_str().unwrap_or_default().to_owned(),
            tags: crate::session_tags::tags_of(&v["tags"]),
        })
    }

    pub fn name(&self) -> &str {
        self.path.rsplit('/').next().unwrap_or(&self.path)
    }

    pub fn depth(&self) -> usize {
        self.path.matches('/').count()
    }

    /// The title for a document, else its file name.
    pub fn label(&self) -> &str {
        match self.kind {
            Kind::Dir => self.name(),
            _ => self.title.as_deref().filter(|t| !t.trim().is_empty()).unwrap_or(self.name()),
        }
    }
}

#[derive(Clone, Debug, PartialEq)]
pub struct Document {
    pub project: String,
    pub path: String,
    pub kind: Kind,
    pub title: Option<String>,
    pub front_matter: Option<Value>,
    pub body: String,
    /// RFC 3339, as the daemon gives it.
    pub modified: String,
    /// An image's width and height in its own pixels, as `drive.read` gives them.
    pub pixels: Option<(u32, u32)>,
}

impl Document {
    /// A `file.read` answer, placed in its folder (`file_folder`) under its own name.
    pub fn from_file_json(v: &Value) -> Document {
        let mut doc = Document::from_json(v);
        let full = v["path"].as_str().unwrap_or_default();
        let (dir, name) = full.rsplit_once('/').unwrap_or(("", full));
        doc.project = file_folder(v["machine"].as_str().unwrap_or_default(), if dir.is_empty() { "/" } else { dir });
        doc.path = name.to_owned();
        doc
    }

    fn from_json(v: &Value) -> Document {
        let text = |key: &str| v[key].as_str().unwrap_or_default().to_owned();
        let pixel = |key: &str| v[key].as_u64().and_then(|n| u32::try_from(n).ok()).filter(|n| *n > 0);
        let pixels = pixel("width").zip(pixel("height"));
        Document {
            project: text("project"),
            path: text("path"),
            kind: Kind::parse(v["kind"].as_str().unwrap_or_default()),
            title: v["title"].as_str().map(str::to_owned),
            front_matter: v.get("front_matter").filter(|f| !f.is_null()).cloned(),
            body: text("body"),
            modified: text("modified"),
            pixels,
        }
    }
}

/// One `drive.search` hit.
#[derive(Clone, Debug, PartialEq)]
pub struct Hit {
    pub project: String,
    pub machine: String,
    pub path: String,
    pub kind: Kind,
    pub title: Option<String>,
    pub snippet: String,
    /// Character offsets into `snippet`, end exclusive: what the daemon sends.
    pub ranges: Vec<(usize, usize)>,
    pub modified: String,
}

impl Hit {
    fn from_json(v: &Value) -> Option<Hit> {
        let text = |key: &str| v[key].as_str().unwrap_or_default().to_owned();
        let ranges = v["ranges"].as_array().into_iter().flatten().filter_map(|r| Some((r[0].as_u64()? as usize, r[1].as_u64()? as usize))).collect();
        Some(Hit {
            project: text("project"),
            machine: text("machine"),
            path: v["path"].as_str().filter(|s| !s.is_empty())?.to_owned(),
            kind: Kind::parse(v["kind"].as_str().unwrap_or_default()),
            title: v["title"].as_str().map(str::to_owned),
            snippet: text("snippet"),
            ranges,
            modified: text("modified"),
        })
    }

    /// The title for a document, else its file name.
    pub fn label(&self) -> &str {
        self.title.as_deref().filter(|t| !t.trim().is_empty()).unwrap_or_else(|| self.path.rsplit('/').next().unwrap_or(&self.path))
    }
}

/// What `drive.search` answers.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Found {
    pub hits: Vec<Hit>,
    /// The daemon's first index build has not finished: hits can be missing.
    pub indexing: bool,
}

/// A glossary term a document uses, as `glossary.match` answers it: the entry that counts there.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Term {
    pub term: String,
    pub aliases: Vec<String>,
    /// The definition's first sentence.
    pub short: String,
    /// More than 1 when its layer defines it more than once.
    pub definitions: u32,
}

impl Term {
    fn from_json(v: &Value) -> Option<Term> {
        Some(Term {
            term: v["term"].as_str()?.to_owned(),
            aliases: v["aliases"].as_array().into_iter().flatten().filter_map(|a| a.as_str().map(str::to_owned)).collect(),
            short: v["short"].as_str().unwrap_or_default().to_owned(),
            definitions: v["definitions"].as_u64().unwrap_or(1) as u32,
        })
    }

    /// What the reader shows over a use of the term.
    pub fn tip(&self) -> String {
        match self.definitions {
            0 | 1 => format!("{}: {}", self.term, self.short),
            n => format!("{}: {} ({n} definitions)", self.term, self.short),
        }
    }
}

/// The names a document's `use: [...]` glossary fences list, each once, at most `glossary.define`'s 20.
pub fn named_terms(body: &str) -> Vec<String> {
    let mut names: Vec<String> = Vec::new();
    for fence in ktrlr_proto::glossary::fences(body) {
        if let Some(Ok(ktrlr_proto::glossary::Use::Named(listed))) = ktrlr_proto::glossary::parse_use(&fence.body) {
            for name in listed {
                if !names.iter().any(|n| n.eq_ignore_ascii_case(&name)) {
                    names.push(name);
                }
            }
        }
    }
    names.truncate(20);
    names
}

/// The most of a document's terms the reader asks for, in `glossary.match`'s characters.
const TERMS_BUDGET: u32 = 20_000;

/// What `drive.resolve` answers: each asked link with the document it points at, or `None`.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Resolved {
    pub names: Vec<(String, Option<super::doc_links::Target>)>,
    pub paths: Vec<(String, Option<super::doc_links::Target>)>,
}

impl Resolved {
    fn from_json(v: &Value) -> Resolved {
        let rows = |key: &str| -> Vec<(String, Option<super::doc_links::Target>)> {
            v[key]
                .as_array()
                .into_iter()
                .flatten()
                .filter_map(|row| {
                    let link = row["link"].as_str()?.to_owned();
                    let target = match (row["project"].as_str(), row["path"].as_str()) {
                        (Some(project), Some(path)) => Some(super::doc_links::Target { project: project.to_owned(), path: path.to_owned() }),
                        _ => None,
                    };
                    Some((link, target))
                })
                .collect()
        };
        Resolved { names: rows("names"), paths: rows("paths") }
    }
}

/// `drive.projects`: every machine's projects, and each machine that could not answer with why.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Projects {
    pub projects: Vec<Project>,
    pub unreachable: Vec<(String, String)>,
}

/// One file of a project as bytes: what `drive.file` answers.
#[derive(Clone, Debug, PartialEq)]
pub struct FileBytes {
    pub bytes: Vec<u8>,
    pub mime: String,
    /// RFC 3339, UTC, as the daemon gives it.
    pub modified: String,
}

/// Why `drive.file` gave no bytes. The kind decides the status a web view's request gets.
#[derive(Clone, Debug, PartialEq)]
pub enum FileError {
    NotFound(String),
    /// The path is refused: hidden, a symlink, a folder, too large.
    Invalid(String),
    /// Anything else: the machine is unreachable, the daemon is down.
    Unavailable(String),
}

/// Why `drive.read` gave no document. A document that is gone is told from a machine that is offline.
#[derive(Clone, Debug, PartialEq)]
pub enum ReadError {
    NotFound(String),
    Other(String),
}

impl ReadError {
    pub fn message(&self) -> &str {
        match self {
            ReadError::NotFound(m) | ReadError::Other(m) => m,
        }
    }
}

/// Why a write op was refused. `message` is the op's own text, which a dialog shows as it is.
#[derive(Clone, Debug, PartialEq)]
pub struct WriteError {
    pub kind: ktrlr_proto::ErrorKind,
    pub message: String,
}

/// One comment on a Markdown document, from `drive.comments` or a write op's `DocState`.
#[derive(Clone, Debug, PartialEq)]
pub struct DocComment {
    pub id: String,
    pub text: String,
    /// The text commented on, as the Markdown source reads. Empty for a comment on the whole document.
    pub quote: String,
    /// Part of a review already sent to an agent.
    pub sent: bool,
    /// The first and last line of the file it covers, as an agent opening the file counts them. None on the whole document.
    pub lines: Option<(u32, u32)>,
    /// The rectangle of an image it is on, in the image's own pixels.
    pub region: Option<Region>,
    /// Where it is on an HTML document's rendered page.
    pub anchor: Option<PageAnchor>,
}

/// Where a comment is on an HTML document's rendered page: an element and the text on each side of the quote, as
/// `drive.comment` keeps them. The page's comment script finds the spot again from these and the quote.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct PageAnchor {
    pub selector: String,
    pub tag: String,
    pub prefix: String,
    pub suffix: String,
}

impl PageAnchor {
    fn from_json(v: &Value) -> Option<PageAnchor> {
        let text = |key: &str| v[key].as_str().unwrap_or_default().to_owned();
        Some(PageAnchor { selector: v["selector"].as_str()?.to_owned(), tag: text("tag"), prefix: text("prefix"), suffix: text("suffix") })
    }
}

/// A rectangle of an image in the image's own pixels, never the reader's scaled ones.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Region {
    pub x: u32,
    pub y: u32,
    pub w: u32,
    pub h: u32,
}

impl Region {
    fn from_json(v: &Value) -> Option<Region> {
        let n = |key: &str| u32::try_from(v[key].as_u64()?).ok();
        Some(Region { x: n("x")?, y: n("y")?, w: n("w").filter(|w| *w > 0)?, h: n("h").filter(|h| *h > 0)? })
    }
}

impl DocComment {
    fn from_json(v: &Value, sent: bool) -> Option<DocComment> {
        Some(DocComment {
            id: v["id"].as_str().filter(|s| !s.is_empty())?.to_owned(),
            text: v["text"].as_str().unwrap_or_default().to_owned(),
            quote: v["quote"].as_str().unwrap_or_default().to_owned(),
            sent,
            lines: lines_of(v),
            region: v.get("region").and_then(Region::from_json),
            anchor: v.get("anchor").and_then(PageAnchor::from_json),
        })
    }
}

fn uncomment_params(project: &str, path: &str, id: &str) -> Value {
    json!({ "project": project, "path": path, "comment": id })
}

/// `cloud.reply` and `cloud.resolve` take the document as Drive names it; the hub finds the upload and posts as its
/// account. The app is no session, so the reply carries no agent badge.
fn cloud_reply_params(project: &str, path: &str, thread: &str, text: &str) -> Value {
    json!({ "project": project, "path": path, "thread": thread, "text": text })
}

fn cloud_resolve_params(project: &str, path: &str, thread: &str, reopen: bool) -> Value {
    json!({ "project": project, "path": path, "thread": thread, "reopen": reopen })
}

fn lines_of(v: &Value) -> Option<(u32, u32)> {
    let start = u32::try_from(v["start_line"].as_u64()?).ok().filter(|l| *l > 0)?;
    Some((start, v["end_line"].as_u64().and_then(|l| u32::try_from(l).ok()).unwrap_or(start).max(start)))
}

/// A document's comments: the unsent draft, then those of reviews sent already, newest review first.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct DocComments {
    pub draft: Vec<DocComment>,
    pub sent: Vec<DocComment>,
    /// How many reviews `sent` comes from.
    pub sent_reviews: usize,
    /// Threads people wrote on the document's Ktrlr Cloud copy, oldest first: `cloud.pull_comments` brings them.
    pub cloud: Vec<CloudThread>,
}

/// A Ktrlr Cloud thread as the rail shows it, read-only: the server keeps it.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct CloudThread {
    /// The thread's id on the server.
    pub thread: String,
    pub quote: String,
    pub lines: Option<(u32, u32)>,
    /// Who resolved it; None while it is open.
    pub resolved_by: Option<String>,
    pub outdated: bool,
    /// The first comment, then the replies.
    pub comments: Vec<CloudPost>,
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct CloudPost {
    pub author: String,
    /// The badge of an agent that wrote it: its session's name.
    pub agent: Option<String>,
    pub text: String,
    pub deleted: bool,
}

impl CloudThread {
    fn from_json(review: &Value) -> Option<CloudThread> {
        let cloud = review.get("cloud").filter(|c| c.is_object())?;
        let comments: Vec<&Value> = review["comments"].as_array().into_iter().flatten().collect();
        let first = comments.first();
        Some(CloudThread {
            thread: cloud["thread"].as_str()?.to_owned(),
            quote: first.and_then(|c| c["quote"].as_str()).unwrap_or_default().to_owned(),
            lines: first.and_then(|c| lines_of(c)),
            resolved_by: cloud["resolved_by"].as_str().map(str::to_owned),
            outdated: cloud["outdated"].as_bool().unwrap_or(false),
            comments: comments
                .iter()
                .map(|c| {
                    let who = &c["cloud"];
                    CloudPost {
                        author: who["author"].as_str().unwrap_or_default().to_owned(),
                        agent: who["agent"].as_str().map(str::to_owned),
                        text: c["text"].as_str().unwrap_or_default().to_owned(),
                        deleted: who["deleted"].as_bool().unwrap_or(false),
                    }
                })
                .collect(),
        })
    }
}

impl DocComments {
    /// Reads a `DocState` (`draft`, `sent`) or a `drive.comments` answer (`draft`, `reviews`).
    pub fn from_json(v: &Value) -> DocComments {
        let comments = |review: &Value, sent: bool| -> Vec<DocComment> { review["comments"].as_array().into_iter().flatten().filter_map(|c| DocComment::from_json(c, sent)).collect() };
        let draft = v.get("draft").filter(|d| !d.is_null()).map(|d| comments(d, false)).unwrap_or_default();
        let reviews = v.get("sent").or_else(|| v.get("reviews"));
        let sent_reviews: Vec<&Value> = reviews.and_then(Value::as_array).into_iter().flatten().filter(|r| r["status"].as_str().is_none_or(|s| s == "sent")).collect();
        let sent = sent_reviews.iter().flat_map(|r| comments(r, true)).collect();
        // A DocState lists them apart, oldest first; drive.comments mixes them into its reviews, newest first.
        let mut cloud: Vec<CloudThread> = match v.get("cloud").and_then(Value::as_array) {
            Some(threads) => threads.iter().filter_map(CloudThread::from_json).collect(),
            None => reviews.and_then(Value::as_array).into_iter().flatten().rev().filter_map(CloudThread::from_json).collect(),
        };
        // Document order, as the draft's cards: by the anchor's lines, then a thread on the whole document. The sort is
        // stable, so threads on the same lines, and the unanchored ones, stay oldest first.
        cloud.sort_by_key(|t| (t.lines.is_none(), t.lines));
        DocComments { draft, sent, sent_reviews: sent_reviews.len(), cloud }
    }
}

/// What `drive.comment` is asked: a new comment, or with `id` a new text for a draft comment.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct NewComment {
    pub text: String,
    pub quote: String,
    /// 1-based lines of the Markdown body the reader shows (not of the file), first and last.
    pub lines: Option<(u32, u32)>,
    pub id: Option<String>,
    /// The rectangle of an image to comment on, in the image's own pixels.
    pub region: Option<Region>,
    /// Where on an HTML document's page: the quote is then the text as the page renders it.
    pub anchor: Option<PageAnchor>,
}

impl NewComment {
    fn params(&self, project: &str, path: &str) -> Value {
        let mut params = json!({ "project": project, "path": path, "text": self.text });
        if !self.quote.is_empty() {
            params["quote"] = json!(self.quote);
        }
        if let Some((start, end)) = self.lines {
            params["start_line"] = json!(start);
            params["end_line"] = json!(end);
        }
        if let Some(id) = &self.id {
            params["id"] = json!(id);
        }
        if let Some(r) = self.region {
            params["region"] = json!({ "x": r.x, "y": r.y, "w": r.w, "h": r.h });
        }
        if let Some(a) = &self.anchor {
            for (key, value) in [("selector", &a.selector), ("tag", &a.tag), ("prefix", &a.prefix), ("suffix", &a.suffix)] {
                if !value.is_empty() {
                    params[key] = json!(value);
                }
            }
        }
        params
    }
}

/// What `drive.send_comments` answers.
#[derive(Clone, Debug, PartialEq)]
pub struct SentComments {
    pub sent: u32,
    /// The session as the daemon names it.
    pub session: String,
}

/// Why `drive.send_comments` sent nothing. `text` is the feedback when the daemon could not type it, so a person can copy it.
#[derive(Clone, Debug, PartialEq)]
pub struct SendCommentsError {
    pub message: String,
    pub text: Option<String>,
}

/// What `drive.move` answers.
#[derive(Clone, Debug, PartialEq)]
pub struct Moved {
    pub from: String,
    /// The final path: a document's extension may have been added.
    pub to: String,
    pub kind: Kind,
    /// False for a move onto the item's own path, which writes nothing and sends no event.
    pub moved: bool,
}

/// The user a daemon works for.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct User {
    pub name: String,
    /// daemon.json names it. False: `name` is the OS login name, which two people sharing machines may both have.
    pub configured: bool,
}

pub trait Backend: Send + Sync + 'static {
    fn projects(&self) -> Result<Projects, String>;
    fn list(&self, project: &str) -> Result<Vec<Entry>, String>;
    fn read(&self, project: &str, path: &str) -> Result<Document, ReadError>;
    fn file(&self, project: &str, path: &str) -> Result<FileBytes, FileError>;
    /// Makes the folder and every missing one above it; answers each folder made.
    fn mkdir(&self, project: &str, path: &str) -> Result<Vec<String>, WriteError>;
    /// `rename` limits `to` to the item's own folder and one plain name.
    fn move_to(&self, project: &str, path: &str, to: &str, rename: bool) -> Result<Moved, WriteError>;
    fn delete(&self, project: &str, path: &str) -> Result<(), WriteError>;
    /// Writes `bytes` as a new file at `path` (`drive.upload`); never replaces one. Answers the path written.
    fn upload(&self, project: &str, path: &str, bytes: &[u8]) -> Result<String, WriteError> {
        let _ = (project, path, bytes);
        Err(no_daemon())
    }
    /// Types `text` into the agent of `session` (an id as the hub qualifies it) and presses enter. Never forced:
    /// an agent that waits on a prompt refuses.
    fn send(&self, session: &str, text: &str) -> Result<(), WriteError> {
        let _ = (session, text);
        Err(no_daemon())
    }
    /// The document's Ktrlr Cloud read link (`cloud.share`), pushed first when the server lacks it.
    fn share(&self, project: &str, path: &str) -> Result<String, WriteError> {
        let _ = (project, path);
        Err(no_daemon())
    }
    /// A window of a CSV or TSV file (`drive.table`).
    fn table(&self, project: &str, path: &str, ask: &super::table::Ask) -> Result<super::table::Reply, ReadError> {
        let _ = (project, path, ask);
        Err(ReadError::Other(no_daemon().message))
    }
    /// A page of a file's raw text from byte `offset` (`drive.read` with offset): the text and the file's size.
    fn read_page(&self, project: &str, path: &str, offset: u64, length: u64) -> Result<(String, u64), ReadError> {
        let _ = (project, path, offset, length);
        Err(ReadError::Other(no_daemon().message))
    }
    /// The documents of `project` that match `query`, best first.
    fn search(&self, project: &str, query: &str) -> Result<Found, ReadError> {
        let _ = (project, query);
        Err(ReadError::Other(no_daemon().message))
    }
    /// Where a document's wikilinks (`names`) and relative links (`paths`) point (`drive.resolve`), in order.
    fn resolve(&self, project: &str, from: &str, names: &[String], paths: &[String]) -> Result<Resolved, ReadError> {
        let _ = (project, from, names, paths);
        Err(ReadError::Other(no_daemon().message))
    }
    /// The glossary terms a document of `project` uses (`glossary.match`), in the order it first uses them.
    fn terms(&self, project: &str, path: &str) -> Result<Vec<Term>, ReadError> {
        let _ = (project, path);
        Err(ReadError::Other(no_daemon().message))
    }
    /// The entry that counts for each of `names` in a document's scope (`glossary.define`), for the ones something defines.
    fn define(&self, project: &str, path: &str, names: &[String]) -> Result<Vec<Term>, ReadError> {
        let _ = (project, path, names);
        Err(ReadError::Other(no_daemon().message))
    }
    /// The memories of a project's scope (`memory.list`), from the machine the query names or every machine.
    fn memories(&self, query: &MemoryQuery) -> Result<MemoryList, String> {
        let _ = query;
        Err(no_daemon().message)
    }
    /// One memory whole (`memory.show`), by its machine-qualified id.
    fn memory(&self, id: &str) -> Result<MemoryDetail, String> {
        let _ = id;
        Err(no_daemon().message)
    }
    /// A memory write (`memory.add`, `memory.edit`, `memory.retire`, `memory.restore`, `memory.approve`, `memory.feedback`, `memory.delete`) and the daemon's answer.
    fn memory_write(&self, method: &str, params: Value) -> Result<Value, WriteError> {
        let _ = (method, params);
        Err(no_daemon())
    }
    /// A memory's changes (`memory.revisions`), newest first.
    fn memory_revisions(&self, id: &str) -> Result<Vec<super::memory_data::RevisionRow>, String> {
        let _ = id;
        Err(no_daemon().message)
    }
    /// The newest calls that returned a memory (`memory.uses`), on its machine.
    fn memory_uses(&self, id: &str) -> Result<Vec<super::memory_data::UseRow>, String> {
        let _ = id;
        Err(no_daemon().message)
    }
    /// The user this app's daemon works for (`user.show`): the owner of the Personal project's memories.
    fn user(&self) -> Result<User, String> {
        Err(no_daemon().message)
    }
    /// The comments on a Markdown document (`drive.comments`).
    fn comments(&self, project: &str, path: &str) -> Result<DocComments, WriteError> {
        let _ = (project, path);
        Err(no_daemon())
    }
    /// Adds a comment to the document's draft, or changes one (`drive.comment`). Answers the document's comments.
    fn comment(&self, project: &str, path: &str, comment: &NewComment) -> Result<DocComments, WriteError> {
        let _ = (project, path, comment);
        Err(no_daemon())
    }
    /// Deletes a draft comment (`drive.uncomment`). Answers the document's comments.
    fn uncomment(&self, project: &str, path: &str, id: &str) -> Result<DocComments, WriteError> {
        let _ = (project, path, id);
        Err(no_daemon())
    }
    /// Discards the document's unsent draft (`drive.discard_comments`): the daemon keeps it as dismissed. Answers the
    /// document's comments.
    fn discard_comments(&self, project: &str, path: &str) -> Result<DocComments, WriteError> {
        let _ = (project, path);
        Err(no_daemon())
    }
    /// Types the document's draft comments into the agent of `session`, on any machine (`drive.send_comments`), after
    /// `note`, a comment on the whole document that is not kept in the draft.
    fn send_comments(&self, project: &str, path: &str, session: &str, note: Option<&str>) -> Result<SentComments, SendCommentsError> {
        let _ = (project, path, session, note);
        Err(SendCommentsError { message: no_daemon().message, text: None })
    }
    /// Replies to a Ktrlr Cloud thread of the document (`cloud.reply`). The hub pulls the threads again after it.
    fn cloud_reply(&self, project: &str, path: &str, thread: &str, text: &str) -> Result<(), WriteError> {
        let _ = (project, path, thread, text);
        Err(no_daemon())
    }
    /// Resolves a Ktrlr Cloud thread of the document, or opens it again (`cloud.resolve`).
    fn cloud_resolve(&self, project: &str, path: &str, thread: &str, reopen: bool) -> Result<(), WriteError> {
        let _ = (project, path, thread, reopen);
        Err(no_daemon())
    }
    /// The file at the absolute `path` of `machine`, outside Drive (`file.read`). Its `project` is the
    /// file's folder as a `file_folder` id and its `path` the file's name, so a page loads the files beside it.
    fn read_file(&self, machine: &str, path: &str) -> Result<Document, ReadError> {
        let _ = (machine, path);
        Err(ReadError::Other(no_daemon().message))
    }
    /// Asks `machine` to send `file.changed` for the file at `path` for a while (`file.watch`, a lease).
    fn watch_file(&self, machine: &str, path: &str) -> Result<(), String> {
        let _ = (machine, path);
        Ok(())
    }
}

const FILE_FOLDER: &str = "file::";

/// A folder of a machine outside Drive, standing in for a project so the reader and its web view
/// read a linked file and the files beside it through `file.read` and `file.bytes`.
pub fn file_folder(machine: &str, dir: &str) -> String {
    format!("{FILE_FOLDER}{machine}::{dir}")
}

/// The machine and folder of a `file_folder` id; None for a Drive project. An empty folder means the path
/// beside it is already absolute.
pub fn parse_file_folder(project: &str) -> Option<(&str, &str)> {
    project.strip_prefix(FILE_FOLDER)?.split_once("::")
}

fn read_error(e: ktrlr_proto::RpcError) -> ReadError {
    match e.data.kind {
        ktrlr_proto::ErrorKind::NotFound => ReadError::NotFound(e.message),
        _ => ReadError::Other(e.message),
    }
}

pub struct DaemonBackend;

fn call(method: &str, params: Value) -> Result<Value, String> {
    crate::daemon::call(method, params).map_err(|e| e.message)
}

fn write(method: &str, params: Value) -> Result<Value, WriteError> {
    crate::daemon::call(method, params).map_err(|e| WriteError { kind: e.data.kind, message: e.message })
}

impl Backend for DaemonBackend {
    fn projects(&self) -> Result<Projects, String> {
        let reply = call("drive.projects", json!({}))?;
        let projects = reply["projects"].as_array().into_iter().flatten().filter_map(Project::from_json).collect();
        let unreachable =
            reply["machines"].as_array().into_iter().flatten().filter_map(|m| Some((m["name"].as_str()?.to_owned(), m["error"].as_str().filter(|e| !e.is_empty())?.to_owned()))).collect();
        Ok(Projects { projects, unreachable })
    }

    fn memories(&self, query: &MemoryQuery) -> Result<MemoryList, String> {
        let mut params = if query.mine { json!({ "mine": true }) } else { json!({ "scope": query.scope }) };
        // Retired memories stay on the page, faded, so a person can restore them.
        params["status"] = json!("all");
        if let Some(machine) = &query.machine {
            params["machine"] = json!(machine);
        }
        call("memory.list", params).map(|reply| MemoryList::from_json(&reply))
    }

    fn user(&self) -> Result<User, String> {
        let reply = call("user.show", json!({}))?;
        Ok(User { name: reply["user"].as_str().unwrap_or_default().to_owned(), configured: reply["configured"].as_bool().unwrap_or(false) })
    }

    fn memory(&self, id: &str) -> Result<MemoryDetail, String> {
        // A person reading it here is not a use: only calls that bring a memory into work count.
        let reply = call("memory.show", json!({ "id": id, "quiet": true }))?;
        MemoryDetail::from_json(&reply).ok_or_else(|| format!("the daemon answered no memory {id}"))
    }

    fn memory_write(&self, method: &str, params: Value) -> Result<Value, WriteError> {
        write(method, params)
    }

    fn memory_revisions(&self, id: &str) -> Result<Vec<super::memory_data::RevisionRow>, String> {
        call("memory.revisions", json!({ "id": id })).map(|reply| super::memory_data::RevisionRow::list_from_json(&reply))
    }

    fn memory_uses(&self, id: &str) -> Result<Vec<super::memory_data::UseRow>, String> {
        call("memory.uses", json!({ "id": id, "limit": super::memory_data::USES_SHOWN })).map(|reply| super::memory_data::UseRow::list_from_json(&reply))
    }

    fn list(&self, project: &str) -> Result<Vec<Entry>, String> {
        let reply = call("drive.list", json!({ "project": project }))?;
        Ok(reply["entries"].as_array().into_iter().flatten().filter_map(Entry::from_json).collect())
    }

    fn read(&self, project: &str, path: &str) -> Result<Document, ReadError> {
        use ktrlr_proto::ErrorKind;
        crate::daemon::call("drive.read", json!({ "project": project, "path": path })).map(|v| Document::from_json(&v)).map_err(|e| match e.data.kind {
            ErrorKind::NotFound => ReadError::NotFound(e.message),
            _ => ReadError::Other(e.message),
        })
    }

    fn table(&self, project: &str, path: &str, ask: &super::table::Ask) -> Result<super::table::Reply, ReadError> {
        crate::daemon::call("drive.table", ask.params(project, path)).map(|v| super::table::Reply::from_json(&v)).map_err(read_error)
    }

    fn read_page(&self, project: &str, path: &str, offset: u64, length: u64) -> Result<(String, u64), ReadError> {
        let reply = crate::daemon::call("drive.read", json!({ "project": project, "path": path, "offset": offset, "length": length })).map_err(read_error)?;
        Ok((reply["body"].as_str().unwrap_or_default().to_owned(), reply["size"].as_u64().unwrap_or_default()))
    }

    fn mkdir(&self, project: &str, path: &str) -> Result<Vec<String>, WriteError> {
        let reply = write("drive.mkdir", json!({ "project": project, "path": path }))?;
        Ok(reply["created"].as_array().into_iter().flatten().filter_map(|p| p.as_str().map(str::to_owned)).collect())
    }

    fn upload(&self, project: &str, path: &str, bytes: &[u8]) -> Result<String, WriteError> {
        use base64::Engine as _;
        let reply = write("drive.upload", json!({ "project": project, "path": path, "data": base64::engine::general_purpose::STANDARD.encode(bytes) }))?;
        Ok(reply["path"].as_str().unwrap_or(path).to_owned())
    }

    fn move_to(&self, project: &str, path: &str, to: &str, rename: bool) -> Result<Moved, WriteError> {
        let mut params = json!({ "project": project, "path": path, "to": to });
        if rename {
            params["rename"] = json!(true);
        }
        let reply = write("drive.move", params)?;
        let text = |key: &str| reply[key].as_str().unwrap_or_default().to_owned();
        Ok(Moved { from: text("from"), to: text("to"), kind: Kind::parse(reply["kind"].as_str().unwrap_or_default()), moved: reply["moved"].as_bool().unwrap_or(true) })
    }

    fn delete(&self, project: &str, path: &str) -> Result<(), WriteError> {
        write("drive.delete", json!({ "project": project, "path": path })).map(drop)
    }

    fn send(&self, session: &str, text: &str) -> Result<(), WriteError> {
        let mut params = json!({ "session": session, "text": text });
        // A session with several agents takes the text in the one that changed last, as a click on its row opens it.
        if let Some(agent) = crate::sessions::agents::item(&crate::daemon::own_id(session)).and_then(|item| crate::sessions::agents::last_active(&item)) {
            params["agent"] = json!(agent);
        }
        write("session.send", params).map(drop)
    }

    fn share(&self, project: &str, path: &str) -> Result<String, WriteError> {
        let reply = write("cloud.share", json!({ "project": project, "path": path }))?;
        reply["url"].as_str().map(str::to_owned).ok_or_else(|| WriteError { kind: ktrlr_proto::ErrorKind::Internal, message: "cloud.share answered no url".to_owned() })
    }

    fn search(&self, project: &str, query: &str) -> Result<Found, ReadError> {
        let reply = crate::daemon::call("drive.search", json!({ "query": query, "project": project })).map_err(|e| ReadError::Other(e.message))?;
        Ok(Found { hits: reply["hits"].as_array().into_iter().flatten().filter_map(Hit::from_json).collect(), indexing: reply["indexing"].as_bool().unwrap_or(false) })
    }

    fn resolve(&self, project: &str, from: &str, names: &[String], paths: &[String]) -> Result<Resolved, ReadError> {
        let reply = crate::daemon::call("drive.resolve", json!({ "project": project, "from": from, "names": names, "paths": paths })).map_err(|e| ReadError::Other(e.message))?;
        Ok(Resolved::from_json(&reply))
    }

    fn terms(&self, project: &str, path: &str) -> Result<Vec<Term>, ReadError> {
        let reply = crate::daemon::call("glossary.match", json!({ "project": project, "doc": path, "budget": TERMS_BUDGET })).map_err(|e| ReadError::Other(e.message))?;
        Ok(reply["terms"].as_array().into_iter().flatten().filter_map(Term::from_json).collect())
    }

    fn define(&self, project: &str, path: &str, names: &[String]) -> Result<Vec<Term>, ReadError> {
        let reply = crate::daemon::call("glossary.define", json!({ "project": project, "doc": path, "terms": names })).map_err(|e| ReadError::Other(e.message))?;
        Ok(reply["definitions"].as_array().into_iter().flatten().filter_map(|d| Term::from_json(&d["entries"][0])).collect())
    }

    fn comments(&self, project: &str, path: &str) -> Result<DocComments, WriteError> {
        write("drive.comments", json!({ "project": project, "path": path })).map(|v| DocComments::from_json(&v))
    }

    fn comment(&self, project: &str, path: &str, comment: &NewComment) -> Result<DocComments, WriteError> {
        write("drive.comment", comment.params(project, path)).map(|v| DocComments::from_json(&v))
    }

    fn uncomment(&self, project: &str, path: &str, id: &str) -> Result<DocComments, WriteError> {
        write("drive.uncomment", uncomment_params(project, path, id)).map(|v| DocComments::from_json(&v))
    }

    fn discard_comments(&self, project: &str, path: &str) -> Result<DocComments, WriteError> {
        write("drive.discard_comments", json!({ "project": project, "path": path })).map(|v| DocComments::from_json(&v))
    }

    fn cloud_reply(&self, project: &str, path: &str, thread: &str, text: &str) -> Result<(), WriteError> {
        write("cloud.reply", cloud_reply_params(project, path, thread, text)).map(drop)
    }

    fn cloud_resolve(&self, project: &str, path: &str, thread: &str, reopen: bool) -> Result<(), WriteError> {
        write("cloud.resolve", cloud_resolve_params(project, path, thread, reopen)).map(drop)
    }

    fn send_comments(&self, project: &str, path: &str, session: &str, note: Option<&str>) -> Result<SentComments, SendCommentsError> {
        let mut params = json!({ "project": project, "path": path, "session": session });
        if let Some(note) = note {
            params["note"] = json!(note);
        }
        let reply = crate::daemon::call("drive.send_comments", params)
            .map_err(|e| SendCommentsError { text: e.data.detail.as_ref().and_then(|d| d["text"].as_str()).map(str::to_owned), message: e.message })?;
        Ok(SentComments { sent: reply["sent"].as_u64().unwrap_or_default() as u32, session: reply["session"].as_str().unwrap_or(session).to_owned() })
    }

    fn read_file(&self, machine: &str, path: &str) -> Result<Document, ReadError> {
        let reply = crate::daemon::call("file.read", json!({ "machine": machine, "path": path })).map_err(read_error)?;
        Ok(Document::from_file_json(&reply))
    }

    fn watch_file(&self, machine: &str, path: &str) -> Result<(), String> {
        crate::daemon::call("file.watch", json!({ "machine": machine, "path": path })).map(drop).map_err(|e| e.message)
    }

    fn file(&self, project: &str, path: &str) -> Result<FileBytes, FileError> {
        if let Some((machine, dir)) = parse_file_folder(project) {
            let full = if dir.is_empty() { path.to_owned() } else { format!("{}/{path}", dir.trim_end_matches('/')) };
            return file_bytes("file.bytes", json!({ "machine": machine, "path": full }));
        }
        file_bytes("drive.file", json!({ "project": project, "path": path }))
    }
}

/// `drive.file` for a Drive project, `file.bytes` for a linked file's folder: both answer bytes as base64.
fn file_bytes(method: &str, params: Value) -> Result<FileBytes, FileError> {
    use ktrlr_proto::ErrorKind;
    let reply = crate::daemon::call(method, params).map_err(|e| match e.data.kind {
        ErrorKind::NotFound => FileError::NotFound(e.message),
        ErrorKind::Invalid | ErrorKind::InvalidParams => FileError::Invalid(e.message),
        _ => FileError::Unavailable(e.message),
    })?;
    FileBytes::from_json(&reply).map_err(FileError::Unavailable)
}

impl FileBytes {
    fn from_json(v: &Value) -> Result<FileBytes, String> {
        use base64::Engine as _;
        let data = v["data"].as_str().ok_or("the daemon gave no data")?;
        let bytes = base64::engine::general_purpose::STANDARD.decode(data).map_err(|e| format!("the daemon's data is not base64: {e}"))?;
        Ok(FileBytes { bytes, mime: v["mime"].as_str().unwrap_or("application/octet-stream").to_owned(), modified: v["modified"].as_str().unwrap_or_default().to_owned() })
    }
}

/// For window tests, which have no daemon.
pub struct NoDaemon;

fn no_daemon() -> WriteError {
    WriteError { kind: ktrlr_proto::ErrorKind::Unavailable, message: "no daemon".to_owned() }
}

impl Backend for NoDaemon {
    fn projects(&self) -> Result<Projects, String> {
        Ok(Projects::default())
    }

    fn list(&self, _: &str) -> Result<Vec<Entry>, String> {
        Ok(Vec::new())
    }

    fn read(&self, project: &str, path: &str) -> Result<Document, ReadError> {
        Err(ReadError::Other(format!("no daemon to read {path} in {project}")))
    }

    fn file(&self, project: &str, path: &str) -> Result<FileBytes, FileError> {
        Err(FileError::NotFound(format!("no {path} in {project}")))
    }

    fn mkdir(&self, _: &str, _: &str) -> Result<Vec<String>, WriteError> {
        Err(no_daemon())
    }

    fn move_to(&self, _: &str, _: &str, _: &str, _: bool) -> Result<Moved, WriteError> {
        Err(no_daemon())
    }

    fn delete(&self, _: &str, _: &str) -> Result<(), WriteError> {
        Err(no_daemon())
    }
}

/// The project's files that changed last, newest first: what the tree's Recent section lists.
pub fn recent(entries: &[Entry], n: usize) -> Vec<&Entry> {
    recent_places(entries, n).into_iter().map(|i| &entries[i]).collect()
}

/// `recent`, by place in `entries`.
pub fn recent_places(entries: &[Entry], n: usize) -> Vec<usize> {
    let mut files: Vec<usize> = (0..entries.len()).filter(|&i| entries[i].kind != Kind::Dir).collect();
    // RFC 3339 in UTC sorts as text; the path breaks ties so the order holds still.
    let newest = |a: &usize, b: &usize| entries[*b].modified.cmp(&entries[*a].modified).then_with(|| entries[*a].path.cmp(&entries[*b].path));
    // A project can hold tens of thousands of files: only the newest n are sorted.
    if files.len() > n {
        files.select_nth_unstable_by(n, newest);
        files.truncate(n);
    }
    files.sort_by(newest);
    files
}

/// Puts a listing in the tree's order: folders first at each level, then files, by name. The daemon lists folders
/// first by path, which puts `a/b/c.md` after `z/`, so the order is rebuilt here, once per listing: a sort on every
/// frame made a large project's tree crawl (t-oz7opq7f).
pub fn sort_tree(entries: &mut [Entry]) {
    entries.sort_by_cached_key(sort_key);
}

/// The rows the tree shows, from entries in `sort_tree`'s order: nothing under a folder that is folded.
pub fn tree_rows<'a>(entries: &'a [Entry], folded: &HashSet<String>) -> Vec<&'a Entry> {
    tree_row_places(entries, folded).into_iter().map(|i| &entries[i]).collect()
}

/// `tree_rows`, by place in `entries`.
pub fn tree_row_places(entries: &[Entry], folded: &HashSet<String>) -> Vec<usize> {
    (0..entries.len()).filter(|&i| !ancestors(&entries[i].path).any(|dir| folded.contains(dir))).collect()
}

/// Every folder of the project: what Collapse all folds.
pub fn folders(entries: &[Entry]) -> HashSet<String> {
    entries.iter().filter(|e| e.kind == Kind::Dir).map(|e| e.path.clone()).collect()
}

/// The folds that show `path`: the folders above it open. With `alone`, every other folder folds too, so the tree
/// shows the top level and the way down to `path`.
pub fn folds_showing(entries: &[Entry], folded: &HashSet<String>, path: &str, alone: bool) -> HashSet<String> {
    let above: HashSet<&str> = ancestors(path).collect();
    let start = if alone { folders(entries) } else { folded.clone() };
    start.into_iter().filter(|dir| !above.contains(dir.as_str())).collect()
}

/// A tree row as the keyboard cursor sees it: a folder folds, its depth is its indent.
pub struct NavRow {
    depth: usize,
    open: Option<bool>,
}

impl NavRow {
    pub fn new(entry: &Entry, folded: &HashSet<String>) -> Self {
        NavRow { depth: entry.depth(), open: (entry.kind == Kind::Dir).then(|| !folded.contains(&entry.path)) }
    }
}

impl crate::ui::list_nav::NavItem for NavRow {
    fn depth(&self) -> usize {
        self.depth
    }

    fn expanded(&self) -> Option<bool> {
        self.open
    }
}

/// Each segment as (is a file, lowercase name), so a folder sorts before a file beside it and its
/// children follow it.
fn sort_key(entry: &Entry) -> Vec<(bool, String)> {
    let parts: Vec<&str> = entry.path.split('/').collect();
    let last = parts.len() - 1;
    parts.iter().enumerate().map(|(i, part)| (i == last && entry.kind != Kind::Dir, part.to_lowercase())).collect()
}

fn ancestors(path: &str) -> impl Iterator<Item = &str> {
    path.match_indices('/').map(move |(i, _)| &path[..i])
}

/// The picker's order: repos, then workspaces, then shared, then personal. Within a group `local` comes first, then
/// the other machines by name, then the projects by name.
pub fn grouped(projects: &[Project]) -> Vec<&Project> {
    let rank = |kind: ProjectKind| match kind {
        ProjectKind::Repo => 0,
        ProjectKind::Workspace => 1,
        ProjectKind::Shared => 2,
        ProjectKind::Personal => 3,
    };
    let mut sorted: Vec<&Project> = projects.iter().collect();
    sorted.sort_by_key(|p| (rank(p.kind), p.machine != crate::daemon::LOCAL_MACHINE, &p.machine, &p.name));
    sorted
}

#[cfg(test)]
mod tests {
    use super::*;

    fn project(machine: &str, kind: ProjectKind, name: &str) -> Project {
        Project { id: format!("{machine}/drive/{name}"), machine: machine.into(), kind, name: name.into(), documents: 0, root: None }
    }

    #[test]
    fn the_picker_orders_repos_workspaces_then_shared_and_local_first_in_each() {
        let projects = vec![
            project("local", ProjectKind::Shared, "shared"),
            project("box", ProjectKind::Repo, "a/a"),
            project("local", ProjectKind::Workspace, "plan"),
            project("local", ProjectKind::Repo, "z/z"),
            project("box", ProjectKind::Shared, "shared"),
            project("local", ProjectKind::Repo, "b/b"),
            project("local", ProjectKind::Workspace, "home"),
            project("alpha", ProjectKind::Repo, "c/c"),
        ];
        let ids: Vec<&str> = grouped(&projects).into_iter().map(|p| p.id.as_str()).collect();
        assert_eq!(ids, ["local/drive/b/b", "local/drive/z/z", "alpha/drive/c/c", "box/drive/a/a", "local/drive/home", "local/drive/plan", "local/drive/shared", "box/drive/shared"]);
    }

    #[test]
    fn a_project_kind_comes_from_the_daemon_and_defaults_to_a_repo() {
        let kind = |v: Value| Project::from_json(&v).unwrap().kind;
        let base = |k: &str| json!({"id": "local/drive/x", "machine": "local", "kind": k});
        assert_eq!((kind(base("workspace")), kind(base("shared")), kind(base("repo"))), (ProjectKind::Workspace, ProjectKind::Shared, ProjectKind::Repo));
        assert_eq!(kind(json!({"id": "local/drive/x", "machine": "local"})), ProjectKind::Repo);
    }

    #[test]
    fn recent_lists_files_newest_first() {
        let at = |path: &str, kind: Kind, modified: &str| Entry { modified: modified.into(), ..entry(path, kind) };
        let entries = vec![
            at("plans", Kind::Dir, "2026-12-05T10:00:00Z"),
            at("plans/a.md", Kind::Markdown, "2026-12-01T00:00:00Z"),
            at("b.rs", Kind::Other, "2026-12-04T00:00:00Z"),
            at("c.md", Kind::Markdown, "2026-12-04T00:00:00Z"),
        ];
        let paths: Vec<&str> = recent(&entries, 2).into_iter().map(|e| e.path.as_str()).collect();
        assert_eq!(paths, ["b.rs", "c.md"]);
    }

    fn entry(path: &str, kind: Kind) -> Entry {
        Entry { path: path.into(), kind, title: None, modified: String::new(), tags: Vec::new() }
    }

    #[test]
    fn the_tree_puts_folders_first_under_their_parent_and_hides_folded_ones() {
        let mut entries = vec![
            entry("plans", Kind::Dir),
            entry("research", Kind::Dir),
            entry("README.md", Kind::Markdown),
            entry("plans/b.md", Kind::Markdown),
            entry("plans/old", Kind::Dir),
            entry("plans/old/a.md", Kind::Markdown),
            entry("research/x.md", Kind::Markdown),
        ];
        sort_tree(&mut entries);
        let paths = |folded: &[&str]| tree_rows(&entries, &folded.iter().map(|s| s.to_string()).collect()).iter().map(|e| e.path.clone()).collect::<Vec<_>>();
        assert_eq!(paths(&[]), ["plans", "plans/old", "plans/old/a.md", "plans/b.md", "research", "research/x.md", "README.md"]);
        assert_eq!(paths(&["plans"]), ["plans", "research", "research/x.md", "README.md"]);
        assert_eq!(paths(&["plans/old"]), ["plans", "plans/old", "plans/b.md", "research", "research/x.md", "README.md"]);
    }

    #[test]
    fn collapse_all_folds_every_folder_and_showing_a_path_opens_only_the_folders_above_it() {
        let entries = vec![entry("plans", Kind::Dir), entry("plans/old", Kind::Dir), entry("plans/old/a.md", Kind::Markdown), entry("research", Kind::Dir), entry("README.md", Kind::Markdown)];
        let sorted = |set: HashSet<String>| {
            let mut v: Vec<String> = set.into_iter().collect();
            v.sort();
            v
        };
        assert_eq!(sorted(folders(&entries)), ["plans", "plans/old", "research"]);
        let all = folders(&entries);
        assert_eq!(sorted(folds_showing(&entries, &all, "plans/old/a.md", false)), ["research"], "the folders above it open");
        assert_eq!(sorted(folds_showing(&entries, &all, "plans/old", false)), ["plans/old", "research"], "a folder shows, and stays folded itself");
        assert_eq!(sorted(folds_showing(&entries, &HashSet::new(), "plans/old/a.md", false)), Vec::<String>::new(), "an open tree stays open");
        assert_eq!(sorted(folds_showing(&entries, &HashSet::new(), "plans/old/a.md", true)), ["research"], "alone folds the rest");
        assert_eq!(sorted(folds_showing(&entries, &HashSet::new(), "README.md", true)), ["plans", "plans/old", "research"]);
    }

    #[test]
    fn a_document_shows_its_title_and_a_folder_its_name() {
        let mut doc = entry("plans/2026-12-05-runs.md", Kind::Markdown);
        assert_eq!((doc.label(), doc.depth()), ("2026-12-05-runs.md", 1));
        doc.title = Some("Runs".into());
        assert_eq!(doc.label(), "Runs");
        assert_eq!(entry("plans", Kind::Dir).label(), "plans");
    }

    #[test]
    fn a_file_reply_decodes_its_bytes_and_keeps_its_mime() {
        let file = FileBytes::from_json(&json!({"data": "iVBORw0=", "mime": "image/png", "modified": "2026-12-05T12:00:00Z"})).unwrap();
        assert_eq!((file.bytes.as_slice(), file.mime.as_str()), (&[0x89, b'P', b'N', b'G', 0x0d][..], "image/png"));
        assert!(FileBytes::from_json(&json!({"mime": "image/png"})).is_err());
        assert!(FileBytes::from_json(&json!({"data": "not base64!"})).is_err());
    }

    #[test]
    fn replies_parse_into_records_with_their_machine() {
        let p = Project::from_json(&json!({"id": "box/drive/shared", "machine": "box", "kind": "shared", "name": "shared", "documents": 3, "root": "/srv/drive/shared"})).unwrap();
        assert_eq!(p, Project { id: "box/drive/shared".into(), machine: "box".into(), kind: ProjectKind::Shared, name: "shared".into(), documents: 3, root: Some("/srv/drive/shared".into()) });
        assert_eq!(Project::from_json(&json!({"id": "box/drive/old", "machine": "box"})).unwrap().root, None, "an older machine sends no root");
        assert_eq!(Project::from_json(&json!({"id": "shared", "name": "shared"})), None, "a project without its machine is not guessed as local");
        let d = Document::from_json(&json!({"project": "local/drive/shared", "path": "a.md", "kind": "markdown", "title": "A", "front_matter": null, "body": "# A"}));
        assert_eq!((d.kind, d.front_matter, d.body.as_str()), (Kind::Markdown, None, "# A"));
        let local = Project { machine: "local".into(), ..p.clone() };
        let both = [p.clone(), local];
        let order: Vec<&str> = grouped(&both).iter().map(|p| p.machine.as_str()).collect();
        assert_eq!(order, ["local", "box"]);
    }

    #[test]
    fn a_doc_state_gives_the_draft_and_the_sent_reviews_and_a_comments_answer_reads_the_same() {
        let comment = |id: &str, quote: &str| json!({ "id": id, "text": format!("on {id}"), "quote": quote, "start_line": 3, "end_line": 3 });
        let state = json!({ "machine": "box", "project": "box/drive/p", "path": "a.md", "draft": { "status": "draft", "comments": [comment("box/rc-1", "alpha"), comment("box/rc-2", "")] }, "sent": [{ "status": "sent", "comments": [comment("box/rc-3", "beta")] }] });
        let read = DocComments::from_json(&state);
        let ids = |list: &[DocComment]| list.iter().map(|c| (c.id.clone(), c.quote.clone(), c.sent)).collect::<Vec<_>>();
        assert_eq!(ids(&read.draft), [("box/rc-1".into(), "alpha".into(), false), ("box/rc-2".into(), String::new(), false)]);
        assert_eq!(ids(&read.sent), [("box/rc-3".into(), "beta".into(), true)]);
        assert_eq!((read.draft[0].lines, read.draft[1].lines), (Some((3, 3)), Some((3, 3))));
        assert_eq!(DocComment::from_json(&json!({ "id": "rc-5", "start_line": 0, "end_line": 0 }), false).unwrap().lines, None, "a comment on the whole document has no lines");
        let answer = json!({ "project": "box/drive/p", "path": "a.md", "reviews": [{ "status": "sent", "comments": [comment("box/rc-3", "beta")] }, { "status": "dismissed", "comments": [comment("box/rc-4", "gone")] }] });
        let read = DocComments::from_json(&answer);
        assert!(read.draft.is_empty());
        assert_eq!(ids(&read.sent), [("box/rc-3".into(), "beta".into(), true)], "a dismissed review is not a comment to show");
    }

    #[test]
    fn cloud_threads_read_from_a_doc_state_and_from_a_comments_answer() {
        let post = |author: &str, agent: Option<&str>, text: &str| json!({ "id": format!("box/rc-{text}"), "text": text, "quote": "Ship it", "start_line": 4, "end_line": 4, "cloud": { "id": "c", "author": author, "agent": agent } });
        let thread = |id: &str, resolved: Option<&str>| json!({ "id": format!("box/rv-{id}"), "status": if resolved.is_some() { "dismissed" } else { "open" }, "cloud": { "thread": id, "resolved_by": resolved }, "comments": [post("bea", None, "Why?"), post("Ada", Some("fix-dates"), "Moved.")] });
        let state = json!({ "draft": null, "sent": [], "cloud": [thread("th-1", None), thread("th-2", Some("Ada"))] });
        let read = DocComments::from_json(&state);
        assert_eq!(read.cloud.iter().map(|t| t.thread.as_str()).collect::<Vec<_>>(), ["th-1", "th-2"]);
        let first = &read.cloud[0];
        assert_eq!((first.quote.as_str(), first.lines, first.resolved_by.as_deref()), ("Ship it", Some((4, 4)), None));
        assert_eq!(first.comments[1], CloudPost { author: "Ada".into(), agent: Some("fix-dates".into()), text: "Moved.".into(), deleted: false });
        assert_eq!(read.cloud[1].resolved_by.as_deref(), Some("Ada"));
        assert!(read.sent.is_empty(), "a cloud thread is not a sent review");
        let answer = json!({ "reviews": [thread("th-2", Some("Ada")), thread("th-1", None)] });
        assert_eq!(DocComments::from_json(&answer).cloud.iter().map(|t| t.thread.as_str()).collect::<Vec<_>>(), ["th-1", "th-2"], "oldest first");
    }

    #[test]
    fn cloud_threads_sort_by_their_lines_with_the_unanchored_ones_last() {
        let thread = |id: &str, line: Option<u32>| {
            json!({ "id": format!("box/rv-{id}"), "cloud": { "thread": id }, "comments": [match line {
            Some(n) => json!({ "id": "c", "text": "t", "quote": "q", "start_line": n, "end_line": n, "cloud": { "author": "bea" } }),
            None => json!({ "id": "c", "text": "t", "cloud": { "author": "bea" } }),
        }] })
        };
        let state = json!({ "cloud": [thread("whole", None), thread("late", Some(13)), thread("early", Some(7)), thread("also-early", Some(7)), thread("whole-2", None)] });
        let order: Vec<String> = DocComments::from_json(&state).cloud.into_iter().map(|t| t.thread).collect();
        assert_eq!(order, ["early", "also-early", "late", "whole", "whole-2"]);
    }

    #[test]
    fn cloud_writes_name_the_document_and_thread_as_the_ops_take_them() {
        assert_eq!(super::cloud_reply_params("box/drive/p", "a.md", "th-1", "Done"), json!({ "project": "box/drive/p", "path": "a.md", "thread": "th-1", "text": "Done" }));
        assert_eq!(super::cloud_resolve_params("box/drive/p", "a.md", "th-1", true), json!({ "project": "box/drive/p", "path": "a.md", "thread": "th-1", "reopen": true }));
    }

    #[test]
    fn an_uncomment_names_the_comment_as_the_op_takes_it() {
        assert_eq!(super::uncomment_params("box/drive/p", "a.md", "box/rc-1"), json!({ "project": "box/drive/p", "path": "a.md", "comment": "box/rc-1" }));
    }

    #[test]
    fn a_new_comment_sends_only_what_it_has() {
        let whole = NewComment { text: "Why?".into(), ..NewComment::default() };
        assert_eq!(whole.params("local/drive/p", "a.md"), json!({ "project": "local/drive/p", "path": "a.md", "text": "Why?" }));
        let lined = NewComment { text: "Why?".into(), quote: "alpha".into(), lines: Some((2, 3)), ..NewComment::default() };
        assert_eq!(lined.params("local/drive/p", "a.md"), json!({ "project": "local/drive/p", "path": "a.md", "text": "Why?", "quote": "alpha", "start_line": 2, "end_line": 3 }));
    }

    #[test]
    fn a_region_goes_out_and_comes_back_in_image_pixels() {
        let region = Region { x: 4, y: 5, w: 60, h: 7 };
        let boxed = NewComment { text: "this".into(), region: Some(region), ..NewComment::default() };
        assert_eq!(boxed.params("local/drive/p", "a.png")["region"], json!({ "x": 4, "y": 5, "w": 60, "h": 7 }));
        let read = DocComments::from_json(
            &json!({ "draft": { "comments": [{ "id": "rc-1", "text": "this", "quote": "", "region": { "x": 4, "y": 5, "w": 60, "h": 7 } }, { "id": "rc-2", "region": { "x": 0, "y": 0, "w": 0, "h": 1 } }] } }),
        );
        assert_eq!(read.draft.iter().map(|c| c.region).collect::<Vec<_>>(), [Some(region), None], "an empty region is no region");
    }
}
