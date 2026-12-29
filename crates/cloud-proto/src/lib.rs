//! The JSON the Ktrlr Cloud server (`ktrlr-cloud`) sends and takes. The server and every client
//! (the ktrl daemon's `cloud.*` ops, the web app's types) build on these, so a field changes in one place.

pub mod anchor;

use serde::{Deserialize, Serialize};

/// `GET /healthz`: 200 when the server answers and its database opens, 503 otherwise.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Health {
    /// Why the server is unhealthy goes to its log, not here: anyone may ask (audit L6).
    pub ok: bool,
}

/// `GET /version`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Version {
    /// Always `ktrlr-cloud`.
    pub name: String,
    /// The release the binary was built from: the ktrlr workspace version.
    pub version: String,
    /// The database schema version the server migrated to.
    pub schema: u32,
}

/// A person who signs in to the web app.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Account {
    pub id: String,
    pub email: String,
    /// The name people see on comments. Absent until the person sets one.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub display_name: Option<String>,
    /// RFC 3339, UTC.
    pub created_at: String,
    /// RFC 3339, UTC. A disabled account cannot sign in.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub disabled_at: Option<String>,
    /// RFC 3339, UTC. Absent until the first sign-in.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub last_sign_in_at: Option<String>,
}

/// The body of every error response from `/api`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ApiError {
    pub error: String,
}

/// An API token as its owner sees it. The secret shows only once, when the token is made.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ApiToken {
    pub id: String,
    pub name: String,
    /// `read` or `push`.
    pub scope: String,
    /// RFC 3339, UTC. Absent for a token that never expires.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub expires_at: Option<String>,
    /// RFC 3339, UTC, to the hour.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub last_used_at: Option<String>,
    pub created_at: String,
}

/// `POST /api/v1/auth/code`: mail a sign-in code. Answers 202 whether or not the address may sign in.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SignInStart {
    pub email: String,
}

/// `POST /api/v1/auth/verify`: trade the mailed code for a session cookie. Answers with the [`Account`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SignInVerify {
    pub email: String,
    pub code: String,
}

/// `PATCH /api/v1/me`. An empty or absent `display_name` clears it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AccountUpdate {
    #[serde(default)]
    pub display_name: Option<String>,
}

/// `POST /api/v1/tokens`, from a signed-in browser only: a token cannot make tokens.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TokenCreate {
    pub name: String,
    /// `read` or `push`.
    pub scope: String,
    /// `""` (never), `1d`, `7d`, `30d`, `90d` or `365d`.
    #[serde(default)]
    pub expires_in: String,
}

/// The answer to [`TokenCreate`]: the only time the secret is shown.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TokenCreated {
    pub secret: String,
    pub token: ApiToken,
}

/// What a pushed document is: the kinds a Drive reader renders as text.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum DocumentKind {
    Markdown,
    Html,
}

/// What a Drive project is, from its folder: the picker groups projects by it, as the desktop Drive does.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum ProjectKind {
    /// An `<owner>/<repo>` folder.
    Repo,
    /// A `workspaces/<name>` folder.
    Workspace,
    /// The `shared` folder.
    Shared,
    /// The `personal` folder.
    Personal,
}

impl ProjectKind {
    pub fn as_str(self) -> &'static str {
        match self {
            ProjectKind::Repo => "repo",
            ProjectKind::Workspace => "workspace",
            ProjectKind::Shared => "shared",
            ProjectKind::Personal => "personal",
        }
    }

    pub fn parse(text: &str) -> Option<Self> {
        [ProjectKind::Repo, ProjectKind::Workspace, ProjectKind::Shared, ProjectKind::Personal].into_iter().find(|k| k.as_str() == text)
    }
}

/// `PUT /api/v1/documents`, with a `push` token: adds a document, or replaces the one the account already has from
/// the same source. The source is `(machine, project, path)`, so two machines' documents with the same path never
/// meet.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DocumentPush {
    /// The machine whose Drive holds the document, as the pushing hub names it.
    pub machine: String,
    /// The Drive project on that machine: `shared`, `workspaces/<name>` or `<owner>/<repo>`.
    pub project: String,
    /// The document's path in the project.
    pub path: String,
    pub kind: DocumentKind,
    /// The project's kind. A hub that predates it sends none, and its projects group under their machine.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub project_kind: Option<ProjectKind>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub title: Option<String>,
    /// The file's text, exactly as it is on disk.
    pub content: String,
    /// The lowercase hex SHA-256 of `content`'s bytes. The server checks it, so a document that changed on the way
    /// is refused rather than stored.
    pub sha256: String,
}

/// A document as its owner sees it, without its content.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Document {
    pub id: String,
    pub machine: String,
    pub project: String,
    pub path: String,
    pub kind: DocumentKind,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub title: Option<String>,
    pub sha256: String,
    /// Bytes.
    pub size: u64,
    /// 1 for the first push; each push that changes the content adds one.
    pub version: u32,
    /// RFC 3339, UTC.
    pub created_at: String,
    /// RFC 3339, UTC: the last push that changed the content.
    pub updated_at: String,
}

/// A document and its text: what the owner's reader shows.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DocumentBody {
    pub document: Document,
    /// The text as pushed, front matter included.
    pub content: String,
    /// For an HTML document on a server with a usercontent origin: the URL the reader puts in its sandboxed frame.
    /// It names this version only and expires, so read the document again for a new one.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub frame_url: Option<String>,
}

/// `GET /api/v1/documents?machine=&project=&limit=&after=`: one page of the account's documents, newest change
/// first. `machine` and `project` each narrow the list to that source when given.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DocumentList {
    pub documents: Vec<ListedDocument>,
    /// Pass as `after` for the next page. Absent on the last page.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub next: Option<String>,
}

/// A document in a listing, with its live read link so a list can show share state without another call.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ListedDocument {
    #[serde(flatten)]
    pub document: Document,
    /// The live read link, or null when the document has none (or it expired). Always sent, so null means no link.
    pub link: Option<DocumentLink>,
}

/// A document's live read link as a listing shows it. The slug stays out: `GET /api/v1/shares` or the document's
/// Share panel gives the URL.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DocumentLink {
    /// RFC 3339, UTC. Absent for a link that never expires.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub expires_at: Option<String>,
}

/// `GET /api/v1/projects?limit=&after=`: one page of the account's sources, by machine then project. The same
/// project on two machines is two entries: their paths can collide, so they are never merged.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ProjectList {
    pub projects: Vec<ProjectSummary>,
    /// Pass as `after` for the next page. Absent on the last page.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub next: Option<String>,
}

/// One source, `(machine, project)`, and what the account keeps from it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ProjectSummary {
    pub machine: String,
    pub project: String,
    /// The kind its pushes carried. Absent when none did.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub kind: Option<ProjectKind>,
    pub documents: u64,
    /// RFC 3339, UTC: the newest `updated_at` among its documents.
    pub updated_at: String,
    /// How many of its documents have a live read link.
    pub links: u64,
}

/// `GET /api/v1/shares?limit=&after=`: one page of the account's live read links, newest first.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ShareList {
    pub shares: Vec<Share>,
    /// Pass as `after` for the next page. Absent on the last page.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub next: Option<String>,
}

/// The answer to [`DocumentPush`]: 201 for a new document, 200 for one that existed.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DocumentPushed {
    pub document: Document,
    /// The account that owns the document: the token's.
    pub account: String,
    /// False when the server already had this content for this source: nothing was written.
    pub changed: bool,
}

/// `PUT /api/v1/documents/{id}/share`, with a `push` token or a session: makes the document's read link, or changes
/// the expiry of the one it has. A document has at most one link, so sharing again keeps the URL.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ShareCreate {
    /// `""` (never), `1d`, `7d` or `30d`.
    #[serde(default)]
    pub expires_in: String,
}

/// A document's read link as its owner sees it. Anyone with the slug reads the document until the link expires or
/// the owner revokes it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Share {
    pub id: String,
    /// The secret part of the link: `<server>/s/<slug>`.
    pub slug: String,
    pub document: Document,
    /// RFC 3339, UTC. Absent for a link that never expires.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub expires_at: Option<String>,
    /// RFC 3339, UTC.
    pub created_at: String,
}

/// `GET /api/v1/public/{slug}`, with no sign-in: what an anonymous reader of a link sees. It leaves out the
/// machine, the project and the owner's email.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SharedDocument {
    /// The file name, the last part of the document's path.
    pub name: String,
    pub kind: DocumentKind,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub title: Option<String>,
    /// The owner's display name. Absent when they set none.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub owner: Option<String>,
    /// RFC 3339, UTC: the last push that changed the content.
    pub updated_at: String,
    /// The lowercase hex SHA-256 of `content`: what a new thread names as the version it was made on.
    pub sha256: String,
    pub content: String,
    /// As [`DocumentBody::frame_url`], for a link's readers.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub frame_url: Option<String>,
}

/// Where a thread sits in a document: 1-based source lines, front matter included, and the rendered text the reader
/// selected. A push moves the lines; [`Thread::outdated`] says the quote is gone.
///
/// In an HTML document the page's comment script also sends the text around the quote and the element that holds
/// it, which find the quote again in the page; the server works out the lines from the quote and ignores the lines
/// it was sent.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Anchor {
    pub start_line: u32,
    pub end_line: u32,
    pub quote: String,
    /// Up to 32 characters of page text before the quote. HTML only.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub prefix: String,
    /// Up to 32 characters of page text after the quote. HTML only.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub suffix: String,
    /// A CSS selector of the element that holds the quote, unique in the page when it was made; may be empty. HTML only.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub selector: String,
    /// That element's tag name, lowercase. HTML only.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub tag: String,
}

/// Who wrote a comment, as every reader may see it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Author {
    /// The display name the person set. Without one, a signed-in reader sees the part of the email before the
    /// `@`, and a reader who is not signed in sees `Owner` for the document's owner or `Reader <code>` for anyone
    /// else, with a code that stays the same within one document.
    pub name: String,
    /// The API token's or agent's name when an agent wrote it through a token: its badge. A reader who is not
    /// signed in sees `agent`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub agent: Option<String>,
    /// The account's id. Absent for an anonymous reader.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub id: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Comment {
    pub id: String,
    pub thread_id: String,
    /// Absent for a deleted first comment, which stays as a tombstone so its replies keep their place.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub author: Option<Author>,
    /// Empty when deleted.
    pub body: String,
    #[serde(default)]
    pub deleted: bool,
    /// RFC 3339, UTC.
    pub created_at: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub edited_at: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Thread {
    pub id: String,
    pub author: Author,
    /// Absent for a general thread about the whole document.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub anchor: Option<Anchor>,
    /// The quote is no longer in the document. The anchor keeps its last lines, and the next push looks again.
    #[serde(default)]
    pub outdated: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub resolved_at: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub resolved_by: Option<Author>,
    pub created_at: String,
    pub comments: Vec<Comment>,
}

/// What the caller may do with a document's threads.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Viewer {
    /// The caller's account id; absent for an anonymous reader.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub account: Option<String>,
    #[serde(default)]
    pub is_owner: bool,
    /// Signed in with a session or a push token.
    #[serde(default)]
    pub can_comment: bool,
}

/// `GET .../threads?limit=&after=`: one page of a document's threads, oldest first.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ThreadList {
    /// The version the anchors refer to: the document's current SHA-256.
    pub document_sha256: String,
    pub viewer: Viewer,
    pub threads: Vec<Thread>,
    /// Pass as `after` for the next page. Absent on the last page.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub next: Option<String>,
}

/// `POST .../threads`. A document that changed since the reader loaded it answers 409: select the text again.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ThreadCreate {
    /// The SHA-256 of the version the reader saw.
    pub document_sha256: String,
    /// Absent for a general thread.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub anchor: Option<Anchor>,
    pub body: String,
    /// With a push token: the badge to write under instead of the token's name, such as the agent session's name.
    /// A signed-in person may not set it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub agent: Option<String>,
    /// With a push token: write as the token's account with no badge, as its browser does. The hub sets it for the
    /// person's own calls, so a reply from the app is theirs, not an agent's. Not with `agent`.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub person: bool,
}

/// `POST .../threads/{id}/comments` and `PATCH .../comments/{id}`. An edit keeps the comment's badge and ignores `agent`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CommentBody {
    pub body: String,
    /// With a push token: the badge to write under instead of the token's name, such as the agent session's name.
    /// A signed-in person may not set it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub agent: Option<String>,
    /// With a push token: write as the token's account with no badge, as its browser does. The hub sets it for the
    /// person's own calls, so a reply from the app is theirs, not an agent's. Not with `agent`.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub person: bool,
}

/// `PATCH .../threads/{id}`: resolve or reopen. The document's owner and the thread's author may.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ThreadUpdate {
    pub resolved: bool,
    /// With a push token: the badge to write under instead of the token's name, such as the agent session's name.
    /// A signed-in person may not set it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub agent: Option<String>,
    /// With a push token: write as the token's account with no badge, as its browser does. The hub sets it for the
    /// person's own calls, so a reply from the app is theirs, not an agent's. Not with `agent`.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub person: bool,
}

/// `GET /api/v1/search?q=<words>&machine=&project=&limit=<n>`: the caller's documents whose title, path or text hold
/// every word, best match first. Each word matches as a prefix, so a search works while it is typed. `machine` and
/// `project` each narrow it to that source when given. `limit` is 20 by default, at most 50; an empty `q` finds
/// nothing.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SearchHit {
    pub document: Document,
    /// The title the reader shows (the file name when the document has none), cut at the matched words.
    pub title: Vec<TextPart>,
    /// The document's path, cut at the matched words.
    pub path: Vec<TextPart>,
    /// A few words of the text around the best match. Empty when only the title or path matched.
    pub snippet: Vec<TextPart>,
}

/// A run of plain text. `hit` marks the words a search matched: a client shows them highlighted, never as markup.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TextPart {
    pub text: String,
    #[serde(default)]
    pub hit: bool,
}

/// Which of Apple's push services knows a device token.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum PushEnvironment {
    Sandbox,
    Production,
}

/// `POST /push/register`. No push type derives `Debug`, so a token, a handle or a note cannot reach a log by it.
#[derive(Clone, Serialize, Deserialize)]
pub struct PushRegister {
    /// The APNs device token in hex.
    pub token: String,
    pub environment: PushEnvironment,
}

#[derive(Clone, Serialize, Deserialize)]
pub struct PushRegistered {
    /// The token, sealed so that only this server can open it.
    pub handle: String,
}

/// `POST /push/send`.
#[derive(Clone, Serialize, Deserialize)]
pub struct PushSend {
    pub handle: String,
    /// The note the phone opens, sealed, in base64. The server cannot read it.
    pub note: String,
    /// At most 64 bytes. A later notification with the same id replaces this one on the phone.
    pub collapse_id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub badge: Option<u32>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct PushSent {
    pub sent: bool,
}
