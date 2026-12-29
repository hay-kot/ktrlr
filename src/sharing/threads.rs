//! The comment threads on the open document of a share, beside its text: the guest's Documents pane and the Drive view of the host's Share
//! tab hold one of these each, which draws the column of cards, the Comment button on a selection, the box a comment is written in and the
//! controls of the bar. The daemon of the host keeps the threads and decides who may do what; this shows only what the person can use, and a
//! refused comment keeps its text. Every comment and name is another person's text, so a comment is drawn as a document of the share is:
//! its links leave for the web only and its pictures are never loaded.

use std::cell::Cell;
use std::collections::{HashMap, HashSet};
use std::ops::Range;
use std::rc::Rc;
use std::sync::Arc;

use gpui::prelude::FluentBuilder as _;
use gpui::*;
use gpui_base::input::TextareaState;
use gpui_base::text::TextViewState;
use gpui_base::{RangeHighlight, RenderedText, TextViewSelection};
use ktrlr_proto::RpcError;
use serde::Deserialize;
use serde_json::{Value, json};

use crate::daemon;
use crate::diff_view::data::Side as DiffSide;
use crate::drive_view::{Quoted, quoted};
use crate::markdown::Body;
use crate::sessions::calls::SessionCalls;
use crate::settings::{color as c, z};
use crate::sharing::joined::{JoinedState, conversation_session};
use crate::sharing::pictures::Pictures;
use crate::sharing::state::{clean_message, shown_name};
use crate::ui::comment_box::{self, Editor, Float, Settled};
use crate::ui::side_width::{Side, SideWidth, Size, Spec};
use crate::ui::{self, Icon, Tone, selection_button, tokens};

const COLUMN: Spec = Spec { key: "share.threads", side: Side::Right, default: Size::Px(300.0), min: 240.0, max_share: 0.5 };
const BOX: comment_box::Names = comment_box::Names { panel: "share-thread-composer", grip: "share-thread-composer-grip", cancel: "share-thread-cancel", save: "share-thread-save" };

/// How many cards the column draws before it asks: a share may hold hundreds of threads, and every card is drawn on each frame.
const CARDS: usize = 60;

/// How many comments a card draws before it asks: the first, which says what the thread is about, and the newest. For the same reason.
const COMMENTS: usize = 6;

/// The least width, in unzoomed px, that the text and the column share side by side. Under it the column covers the text while it is asked for.
const SIDE_BY_SIDE: f32 = 520.0;

/// How far apart two lines of one quote may be in the document, in bytes of its letters: a block's marks and an empty line.
const LINE_GAP: usize = 200;

/// Whose threads these are, with the app's id of the share.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Source {
    Hosted(String),
    Joined(String),
}

impl Source {
    /// Whether there are threads to show at all. A host from before them has none, also for a guest that may do everything else.
    fn has_threads(&self) -> bool {
        match self {
            Source::Hosted(_) => true,
            Source::Joined(share) => daemon::with_joined(|joined| joined.get(share).is_some_and(|view| view.can_read_threads())),
        }
    }

    fn share(&self) -> &str {
        match self {
            Source::Hosted(share) | Source::Joined(share) => share,
        }
    }

    fn news(&self) -> u64 {
        match self {
            Source::Hosted(share) => daemon::share_thread_changes(share),
            Source::Joined(share) => daemon::with_joined(|joined| joined.thread_news(share)),
        }
    }
}

/// A row of a file of the diff: the side it counts on and its line there.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct DiffRow {
    pub side: DiffSide,
    pub line: u32,
}

impl DiffRow {
    fn wire(self) -> Value {
        json!({ "side": if self.side == DiffSide::Deletions { "old" } else { "new" }, "line": self.line })
    }

    fn label(self) -> String {
        if self.side == DiffSide::Deletions { format!("old L{}", self.line) } else { format!("L{}", self.line) }
    }
}

/// What the stream and the card say of rows `start` to `end`: `L12-14`, `old L7`.
pub fn rows_label(start: DiffRow, end: DiffRow) -> String {
    match (start == end, start.side == end.side) {
        (true, _) => start.label(),
        (false, true) => format!("{}-{}", start.label(), end.line),
        (false, false) => format!("{} to {}", start.label(), end.label()),
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "snake_case")]
enum WireSide {
    New,
    Old,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Deserialize)]
struct WirePoint {
    side: WireSide,
    line: u32,
}

impl WirePoint {
    fn row(self) -> DiffRow {
        DiffRow { side: if self.side == WireSide::Old { DiffSide::Deletions } else { DiffSide::Additions }, line: self.line }
    }
}

/// The rows of a file of the diff a thread is about, from `start` to `end` of one hunk.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Deserialize)]
struct Span {
    start: WirePoint,
    end: WirePoint,
}

/// The rows of a shown thread on the diff, as the diff pane tints them.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DiffMark {
    pub path: String,
    pub start: DiffRow,
    pub end: DiffRow,
    pub active: bool,
}

/// What the diff pane is asked to do.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ThreadsEvent {
    /// A card on the diff was clicked: bring its first row into view.
    ShowRow { path: String, row: DiffRow },
}

impl EventEmitter<ThreadsEvent> for Threads {}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "snake_case")]
enum Kind {
    Host,
    Agent,
    #[serde(other)]
    Guest,
}

#[derive(Clone, Debug, PartialEq, Deserialize)]
struct By {
    kind: Kind,
    #[serde(default)]
    guest: Option<u8>,
    #[serde(default)]
    name: String,
}

#[derive(Clone, Debug, PartialEq, Deserialize)]
struct Comment {
    id: String,
    by: By,
    #[serde(default)]
    text: String,
    #[serde(default)]
    at: u64,
    #[serde(default)]
    edited: bool,
    #[serde(default)]
    deleted: bool,
}

#[derive(Clone, Debug, PartialEq, Deserialize)]
struct Thread {
    id: String,
    #[serde(default)]
    quote: String,
    #[serde(default)]
    line: u32,
    #[serde(default)]
    outdated: bool,
    /// The rows of a thread on the diff.
    #[serde(default)]
    span: Option<Span>,
    /// The file of the diff a thread on it is on: its path for the host, the host's id of it for a guest.
    #[serde(default)]
    file: Option<String>,
    by: By,
    #[serde(default)]
    resolved_by: Option<By>,
    #[serde(default)]
    sent: bool,
    #[serde(default)]
    comments: Vec<Comment>,
}

/// What the daemon answered for the open document.
#[derive(Clone, Debug, Default, PartialEq)]
struct Board {
    revision: u64,
    threads: Vec<Thread>,
    /// How many threads a Send gives the agent.
    to_send: usize,
    /// This guest's last Send, until the agent has it.
    send: Option<GuestSend>,
}

#[derive(Clone, Debug, PartialEq, Deserialize)]
struct GuestSend {
    state: String,
    #[serde(default)]
    why: Option<String>,
}

impl Board {
    /// None while the host's list is on its way. The host answers the threads on the diff per file, each entry with the revision and the
    /// count of the whole diff, so they make one board.
    fn of(source: &Source, document: &str, diff: bool, answer: &Value) -> Option<Board> {
        if diff && let Source::Hosted(_) = source {
            let entries: Vec<&Value> = answer["documents"].as_array().into_iter().flatten().filter(|one| one["diff"] == true).collect();
            let mut threads: Vec<Thread> = Vec::new();
            for entry in &entries {
                let file = entry["document"].as_str().unwrap_or_default();
                let read = entry["threads"].as_array().into_iter().flatten().filter_map(|thread| serde_json::from_value::<Thread>(thread.clone()).ok());
                threads.extend(read.map(|thread| Thread { file: thread.file.clone().or_else(|| Some(file.to_owned())), ..thread }));
            }
            let first = entries.first().copied().unwrap_or(&Value::Null);
            return Some(Board::diff(threads, first));
        }
        if diff && answer["listed"] == true {
            let threads = answer["threads"].as_array().into_iter().flatten().filter_map(|thread| serde_json::from_value(thread.clone()).ok()).collect();
            return Some(Board::diff(threads, answer));
        }
        let one = match source {
            Source::Hosted(_) => match answer["documents"].as_array().into_iter().flatten().find(|one| one["document"] == document) {
                Some(one) => one,
                None => return Some(Board::default()),
            },
            Source::Joined(_) if answer["listed"] == true => answer,
            Source::Joined(_) => return None,
        };
        let mut threads: Vec<Thread> = one["threads"].as_array().into_iter().flatten().filter_map(|thread| serde_json::from_value(thread.clone()).ok()).collect();
        threads.sort_by_key(|thread| thread.line);
        let unsent = threads.iter().filter(|thread| thread.resolved_by.is_none() && !thread.sent).count();
        Some(Board {
            revision: one["revision"].as_u64().unwrap_or(0),
            to_send: one["to_send"].as_u64().map_or(unsent, |count| count as usize),
            send: serde_json::from_value(one["send"].clone()).ok(),
            threads,
        })
    }

    /// The threads on the diff in the order of the paths of their files and down each file. A guest's threads name the host's ids of their
    /// files, which `paths` turns into paths; a host's name paths already.
    fn sort_by_path(&mut self, paths: &HashMap<String, String>) {
        let path = |thread: &Thread| thread.file.as_ref().map(|file| paths.get(file).cloned().unwrap_or_else(|| file.clone()));
        self.threads.sort_by(|a, b| (path(a), a.line).cmp(&(path(b), b.line)));
    }

    /// The threads on the diff, file by file and down each file.
    fn diff(mut threads: Vec<Thread>, one: &Value) -> Board {
        threads.sort_by(|a, b| (&a.file, a.line).cmp(&(&b.file, b.line)));
        let unsent = threads.iter().filter(|thread| thread.resolved_by.is_none() && !thread.sent).count();
        Board {
            revision: one["revision"].as_u64().unwrap_or(0),
            to_send: one["to_send"].as_u64().map_or(unsent, |count| count as usize),
            send: serde_json::from_value(one["send"].clone()).ok(),
            threads,
        }
    }

    fn thread(&self, id: &str) -> Option<&Thread> {
        self.threads.iter().find(|thread| thread.id == id)
    }
}

/// What the person at this app may do, as the daemon says.
#[derive(Clone, Debug, Default, PartialEq)]
struct Rights {
    comment: bool,
    send: bool,
    host: bool,
    /// The guest's own id in the share.
    you: Option<u8>,
    live: bool,
    /// Who the host is, for a guest, and the agent the threads go to.
    host_name: String,
    agent: String,
}

impl Rights {
    /// `diff`: the rights on the threads of the diff, which the host has while guests see the diff.
    fn of(source: &Source, diff: bool) -> Rights {
        match source {
            Source::Hosted(share) => daemon::with_shares(|shares| {
                let on = shares.get(share).filter(|share| !share.is_over() && if diff { share.diff == Some(true) } else { share.documents == Some(true) });
                on.map_or_else(Rights::default, |share| Rights { comment: true, send: true, host: true, live: true, agent: share.agent.clone(), ..Rights::default() })
            }),
            Source::Joined(share) => daemon::with_joined(|joined| {
                let on = joined.get(share).filter(|view| !view.is_over());
                on.map_or_else(Rights::default, |view| Rights {
                    comment: view.can_comment(),
                    send: view.can_send_threads(),
                    host: false,
                    you: view.you,
                    live: view.state == JoinedState::Live,
                    host_name: view.host_name(),
                    agent: view.agent_name(),
                })
            }),
        }
    }

    fn wrote(&self, by: &By) -> bool {
        match by.kind {
            Kind::Host => self.host,
            Kind::Guest => by.guest.is_some() && by.guest == self.you,
            Kind::Agent => false,
        }
    }

    fn can_edit(&self, comment: &Comment) -> bool {
        self.comment && !comment.deleted && self.wrote(&comment.by)
    }

    fn can_delete(&self, comment: &Comment) -> bool {
        self.comment && !comment.deleted && (self.host || self.wrote(&comment.by))
    }

    fn can_resolve(&self, thread: &Thread) -> bool {
        self.comment && (self.host || self.wrote(&thread.by))
    }

    /// Why a control that is there cannot be used now.
    fn held(&self) -> Option<SharedString> {
        (!self.live).then(|| format!("Not connected to {}", self.host_name).into())
    }
}

/// The document the threads are drawn on: its text as the reader holds it.
struct Reader {
    /// Tells one text from the next, so places found in an older one are not used.
    number: u64,
    state: Entity<TextViewState>,
    /// The reader's whole source is a header and then the body, which starts here.
    prefix: usize,
    body: Arc<str>,
    /// The line of the file the body starts on.
    body_line: u32,
}

/// A text as the host compares a quote with it: without marks and link addresses, and with single spaces. `from` has the place in the
/// text of each byte.
struct Letters {
    text: String,
    from: Vec<u32>,
}

impl Letters {
    fn of(source: &str) -> Letters {
        let mut letters = Letters { text: String::with_capacity(source.len()), from: Vec::with_capacity(source.len()) };
        let mut at = 0;
        while let Some(ch) = source[at..].chars().next() {
            let here = at;
            at += ch.len_utf8();
            let ch = match ch {
                ']' => {
                    let rest = &source[at..];
                    let line = &rest[..rest.find('\n').unwrap_or(rest.len())];
                    if let Some(end) = line.strip_prefix('(').and_then(|target| target.find(')')) {
                        at += end + 2;
                    }
                    continue;
                }
                '*' | '_' | '`' | '~' | '[' | '\\' => continue,
                ch if ch.is_whitespace() => ' ',
                ch => ch,
            };
            if ch == ' ' && (letters.text.is_empty() || letters.text.ends_with(' ')) {
                continue;
            }
            letters.text.push(ch);
            letters.from.resize(letters.text.len(), here as u32);
        }
        letters
    }

    /// Where `quote` is in the text these are the letters of: the place nearest to byte `hint` of it.
    fn find(&self, source: &str, quote: &str, hint: usize) -> Option<Range<usize>> {
        let lines = quote.lines().map(|line| Letters::of(line).text.trim().to_owned()).filter(|line| !line.is_empty());
        let mut found: Option<Range<usize>> = None;
        for line in lines {
            match &mut found {
                None => {
                    let hint = self.from.partition_point(|from| (*from as usize) < hint);
                    let after = self.text[hint..].find(&line).map(|at| at + hint);
                    let before = self.text[..hint].rfind(&line);
                    let start = match (before, after) {
                        (Some(before), Some(after)) => {
                            if hint - before < after - hint {
                                before
                            } else {
                                after
                            }
                        }
                        (before, after) => before.or(after)?,
                    };
                    found = Some(start..start + line.len());
                }
                Some(found) => match self.text[found.end..].find(&line).filter(|gap| *gap <= LINE_GAP) {
                    Some(gap) => found.end += gap + line.len(),
                    None => break,
                },
            }
        }
        let found = found?;
        let (start, last) = (self.from[found.start] as usize, self.from[found.end - 1] as usize);
        Some(start..last + source[last..].chars().next()?.len_utf8())
    }
}

/// Where the words of each of `threads` are in `body`, which starts on line `body_line` of the file.
fn places_in(body: &str, body_line: u32, threads: &[Sought]) -> HashMap<String, Range<usize>> {
    let letters = Letters::of(body);
    let lines: Vec<usize> = std::iter::once(0).chain(body.match_indices('\n').map(|(at, _)| at + 1)).collect();
    let place = |sought: &Sought| {
        let hint = lines.get(sought.line.saturating_sub(body_line) as usize).copied().unwrap_or(body.len());
        Some((sought.thread.clone(), letters.find(body, &sought.quote, hint)?))
    };
    threads.iter().filter_map(place).collect()
}

/// A thread whose words are to be found.
struct Sought {
    thread: String,
    quote: String,
    line: u32,
}

struct Pick {
    quoted: Quoted,
    settled: Settled,
}

/// What a new thread is on.
#[derive(Clone, Debug, PartialEq)]
enum Anchor {
    /// These words of the document, which start on this line of the file.
    Text { quote: String, line: u32 },
    /// Rows `start` to `end` of a file of the diff. `file` names it as the daemon does (the path for the host, the host's id for a guest),
    /// and `version` is the file's diff the person read.
    Diff { file: String, path: String, version: String, start: DiffRow, end: DiffRow },
}

#[derive(Clone, Debug, PartialEq)]
enum Writing {
    Start(Anchor),
    Reply { thread: String },
    Edit { thread: String, comment: String },
}

impl Writing {
    fn thread(&self) -> Option<&str> {
        match self {
            Writing::Start(_) => None,
            Writing::Reply { thread } | Writing::Edit { thread, .. } => Some(thread),
        }
    }
}

struct Composer {
    /// Tells one from the next, so an answer that comes late closes only its own.
    number: u64,
    writing: Writing,
    input: Entity<TextareaState>,
    float: Option<Float>,
    error: Option<String>,
    saving: bool,
    _submit: Subscription,
}

enum Act {
    Start { quote: String, line: u32, text: String },
    StartDiff { file: String, version: String, start: DiffRow, end: DiffRow, text: String },
    Reply { thread: String, text: String },
    Edit { thread: String, comment: String, text: String },
    Delete { thread: String, comment: String },
    Resolve { thread: String, reopen: bool },
    Send { seen: u64 },
}

/// The op that does `act` on `document`, or on the diff: the host's own, or the one that asks the host.
fn call_for(source: &Source, document: &str, diff: bool, act: Act) -> (&'static str, Value) {
    match source {
        Source::Hosted(share) => match act {
            Act::Start { quote, line, text } => ("share.comment", json!({ "share": share, "document": document, "quote": quote, "line": line, "text": text })),
            Act::StartDiff { file, version, start, end, text } => {
                ("share.comment", json!({ "share": share, "document": file, "diff": true, "diff_version": version, "start": start.wire(), "end": end.wire(), "text": text }))
            }
            Act::Send { seen } if diff => ("share.send_threads", json!({ "share": share, "diff": true, "seen": seen })),
            Act::Reply { thread, text } => ("share.reply", json!({ "thread": thread, "text": text })),
            Act::Edit { thread, comment, text } => ("share.edit_comment", json!({ "thread": thread, "comment": comment, "text": text })),
            Act::Delete { thread, comment } => ("share.delete_comment", json!({ "thread": thread, "comment": comment })),
            Act::Resolve { thread, reopen } => ("share.resolve", json!({ "thread": thread, "reopen": reopen })),
            Act::Send { seen } => ("share.send_threads", json!({ "share": share, "document": document, "seen": seen })),
        },
        Source::Joined(joined) => {
            let mut params = match act {
                Act::Start { quote, line, text } => json!({ "act": "start", "quote": quote, "line": line, "text": text }),
                Act::StartDiff { file, version, start, end, text } => {
                    json!({ "act": "start_diff", "file": file, "diff_version": version, "start": start.wire(), "end": end.wire(), "text": text })
                }
                Act::Send { seen } if diff => json!({ "act": "send_diff", "seen": seen }),
                Act::Reply { thread, text } => json!({ "act": "reply", "thread": thread, "text": text }),
                Act::Edit { thread, comment, text } => json!({ "act": "edit", "thread": thread, "comment": comment, "text": text }),
                Act::Delete { thread, comment } => json!({ "act": "delete", "thread": thread, "comment": comment }),
                Act::Resolve { thread, reopen } => json!({ "act": if reopen { "reopen" } else { "resolve" }, "thread": thread }),
                Act::Send { seen } => json!({ "act": "send", "seen": seen }),
            };
            params["joined"] = json!(joined);
            if !diff {
                params["document"] = json!(document);
            }
            ("share.joined_thread", params)
        }
    }
}

/// The words of a guest's Send that did not go.
fn refused_send(why: Option<&str>, host: &str) -> String {
    match why {
        Some("turned_down") => format!("{host} turned down your Send"),
        Some("nothing_new") => "Nothing new for the agent".to_owned(),
        Some("not_delivered") => "The comments did not reach the agent".to_owned(),
        Some("not_allowed") => "You can no longer send comments to the agent".to_owned(),
        Some("gone") => "The document is no longer shared".to_owned(),
        Some("already_waiting") => format!("These comments already wait for {host}"),
        Some("too_fast") => "Too many comments in a few seconds. Try again soon".to_owned(),
        _ => "The comments were not sent".to_owned(),
    }
}

/// The last line of the column.
#[derive(Clone, Debug, PartialEq)]
struct Note {
    text: String,
    failed: bool,
}

pub struct Threads {
    source: Source,
    calls: Arc<dyn SessionCalls>,
    /// The open document as the daemon names it: its path in the host's project, or the id a guest has. Empty for the diff.
    document: Option<String>,
    /// The threads are those of the diff, not of a document.
    diff: bool,
    /// The path of each file of the diff by the host's id, for a guest.
    diff_files: HashMap<String, String>,
    reader: Option<Reader>,
    board: Option<Board>,
    /// Where the words of each thread are in the text, by the thread's id.
    places: HashMap<String, Range<usize>>,
    readers: u64,
    placing: bool,
    /// The text or the threads changed while their places were looked for.
    place_again: bool,
    /// The news the last read asked for; None reads again.
    asked: Option<(u64, bool)>,
    reading: bool,
    /// Why the last read failed. It is made again on the next news.
    failed: Option<String>,
    pick: Option<Pick>,
    composer: Option<Composer>,
    composers: u64,
    active: Option<String>,
    /// The threads and comments a call is on its way for.
    busy: HashSet<String>,
    sending: bool,
    /// The comment whose Delete was clicked once.
    deleting: Option<(String, String)>,
    note: Option<Note>,
    all: bool,
    /// The threads that show all their comments.
    whole: HashSet<String>,
    width: SideWidth,
    /// The width of the text and the column together on the last frame, 0 before the first.
    room: Rc<Cell<Pixels>>,
    /// Whether the column covers the text, where both do not fit.
    covers: bool,
    scroll: ScrollHandle,
    /// What has the keyboard after a comment was written.
    home: FocusHandle,
    pictures: Pictures,
    _keys: Subscription,
    _watch: Task<()>,
}

impl Threads {
    pub fn new(source: Source, calls: Arc<dyn SessionCalls>, home: FocusHandle, cx: &mut Context<Self>) -> Self {
        let weak = cx.weak_entity();
        Threads {
            source,
            calls,
            document: None,
            diff: false,
            diff_files: HashMap::new(),
            reader: None,
            board: None,
            places: HashMap::new(),
            readers: 0,
            placing: false,
            place_again: false,
            asked: None,
            reading: false,
            failed: None,
            pick: None,
            composer: None,
            composers: 0,
            active: None,
            busy: HashSet::new(),
            sending: false,
            deleting: None,
            note: None,
            all: false,
            whole: HashSet::new(),
            width: SideWidth::load(COLUMN),
            room: Rc::default(),
            covers: false,
            scroll: ScrollHandle::new(),
            home,
            pictures: Pictures::default(),
            // The text area takes Esc for itself, so it is caught on its way there.
            _keys: cx.intercept_keystrokes(move |event, window, cx| {
                let closed = weak.update(cx, |this, cx| {
                    let escape = event.keystroke.key == "escape" && !event.keystroke.modifiers.modified() && this.typing(window, cx);
                    if escape {
                        this.close_composer(window, cx);
                    }
                    escape
                });
                if closed.unwrap_or(false) {
                    cx.stop_propagation();
                }
            }),
            _watch: daemon::watch_view(cx, Self::follow),
        }
    }

    /// Whether a comment, a reply or an edit is being written.
    pub fn is_writing(&self) -> bool {
        self.composer.is_some()
    }

    fn typing(&self, window: &Window, cx: &App) -> bool {
        self.composer.as_ref().is_some_and(|composer| composer.input.read(cx).focus_handle(cx).is_focused(window))
    }

    /// Shows the threads of `document`. What was being written on another one goes with it.
    pub fn open(&mut self, document: Option<&str>, cx: &mut Context<Self>) {
        if self.document.as_deref() == document && !self.diff {
            return;
        }
        self.show(document.map(str::to_owned), false, cx);
    }

    /// Shows the threads of the diff of the share's session, of every file of it.
    pub fn open_diff(&mut self, cx: &mut Context<Self>) {
        if self.diff && self.document.is_some() {
            return;
        }
        self.show(Some(String::new()), true, cx);
    }

    /// The path of each file of the diff by the id the host gave it, as the guest's list says.
    pub fn set_diff_files(&mut self, files: HashMap<String, String>, cx: &mut Context<Self>) {
        if self.diff_files != files {
            self.diff_files = files;
            if let Some(board) = self.board.as_mut().filter(|_| self.diff) {
                board.sort_by_path(&self.diff_files);
            }
            cx.notify();
        }
    }

    fn show(&mut self, document: Option<String>, diff: bool, cx: &mut Context<Self>) {
        (self.document, self.diff) = (document, diff);
        (self.reader, self.board, self.asked, self.failed) = (None, None, None, None);
        (self.pick, self.composer, self.active, self.deleting, self.note) = (None, None, None, None, None);
        self.busy.clear();
        self.places.clear();
        self.whole.clear();
        self.covers = false;
        (self.sending, self.all) = (false, false);
        self.scroll.set_offset(Point::default());
        self.follow(cx);
    }

    /// The text of the open document as `state` got it: a header of `prefix` bytes, then `body`, which starts on line `body_line` of the file.
    pub fn set_text(&mut self, state: &Entity<TextViewState>, prefix: usize, body: &str, body_line: u32, cx: &mut Context<Self>) {
        if self.reader.as_ref().is_some_and(|reader| reader.state == *state && (reader.prefix, reader.body_line) == (prefix, body_line.max(1)) && *reader.body == *body) {
            return;
        }
        self.pick = None;
        self.readers += 1;
        self.reader = Some(Reader { number: self.readers, state: state.clone(), prefix, body: body.into(), body_line: body_line.max(1) });
        self.places.clear();
        self.place(cx);
        cx.notify();
    }

    /// Finds the words of every thread again, for a new text or new threads. Away from this thread, one search at a time: the text can be
    /// long, and the other side of the share says how many threads there are and how often they change.
    fn place(&mut self, cx: &mut Context<Self>) {
        if self.placing {
            self.place_again = true;
            return;
        }
        let (Some(reader), Some(board)) = (&self.reader, &self.board) else { return self.places.clear() };
        let sought: Vec<Sought> = board.threads.iter().filter(|thread| !thread.outdated).map(|thread| Sought { thread: thread.id.clone(), quote: thread.quote.clone(), line: thread.line }).collect();
        let (number, body, body_line) = (reader.number, reader.body.clone(), reader.body_line);
        self.placing = true;
        let search = cx.background_executor().spawn(async move { places_in(&body, body_line, &sought) });
        cx.spawn(async move |this, cx| {
            let places = search.await;
            let _ = this.update(cx, |this, cx| {
                this.placing = false;
                if this.reader.as_ref().is_some_and(|reader| reader.number == number) {
                    this.places = places;
                    cx.notify();
                }
                if std::mem::take(&mut this.place_again) {
                    this.place(cx);
                }
            });
        })
        .detach();
    }

    /// Reads the threads again when the daemon said they changed. One read is on its way at most.
    pub fn follow(&mut self, cx: &mut Context<Self>) {
        cx.notify();
        let Some(document) = self.document.clone().filter(|_| self.source.has_threads()) else { return };
        let now = (self.source.news(), self.rights().live);
        if self.reading || (self.asked == Some(now) && self.failed.is_none()) {
            return;
        }
        self.reading = true;
        self.asked = Some(now);
        let (calls, source, asked, diff) = (self.calls.clone(), self.source.clone(), document.clone(), self.diff);
        let read = cx.background_executor().spawn(async move {
            let answer = match (&source, diff) {
                (Source::Hosted(share), true) => calls.lifecycle("share.threads", json!({ "share": share, "diff": true })),
                (Source::Joined(joined), true) => calls.lifecycle("share.joined_threads", json!({ "joined": joined, "diff": true })),
                (Source::Hosted(share), false) => calls.lifecycle("share.threads", json!({ "share": share, "document": document })),
                (Source::Joined(joined), false) => calls.lifecycle("share.joined_threads", json!({ "joined": joined, "document": document })),
            };
            answer.map(|answer| Board::of(&source, &document, diff, &answer))
        });
        cx.spawn(async move |this, cx| {
            let answer = read.await;
            let _ = this.update(cx, |this, cx| {
                this.reading = false;
                if this.document.as_ref() != Some(&asked) {
                    this.asked = None;
                    return this.follow(cx);
                }
                match answer {
                    Ok(mut board) => {
                        this.failed = None;
                        if let Some(board) = board.as_mut().filter(|_| this.diff) {
                            board.sort_by_path(&this.diff_files);
                        }
                        // The host's list is on its way again after the link was lost: what is here stays until it comes.
                        if board.is_some() && this.board != board {
                            this.board = board;
                            this.place(cx);
                        }
                        this.follow(cx);
                    }
                    // The next news asks again: at once would be a loop.
                    Err(e) => {
                        this.failed = Some(clean_message(&e.message));
                        cx.notify();
                    }
                }
            });
        })
        .detach();
    }

    /// The words of the open threads in the text the reader draws, each with whether its card is the active one. A resolved thread marks its
    /// words only while it is the active one.
    pub fn marks(&self, rendered: &RenderedText) -> Vec<(Range<usize>, bool)> {
        let (Some(reader), Some(board)) = (&self.reader, &self.board) else { return Vec::new() };
        let shown = board.threads.iter().map(|thread| (thread, self.active.as_deref() == Some(&thread.id))).filter(|(thread, active)| thread.resolved_by.is_none() || *active);
        shown.filter_map(|(thread, active)| Some((self.in_reader(reader, thread, rendered)?, active))).collect()
    }

    fn in_reader(&self, reader: &Reader, thread: &Thread, rendered: &RenderedText) -> Option<Range<usize>> {
        let at = self.places.get(&thread.id)?;
        rendered.range_for_source(reader.prefix + at.start..reader.prefix + at.end)
    }

    /// `marks` as the reader paints them. None while `rendered` is of an older text than these threads are placed in.
    pub fn highlights(&self, rendered: &RenderedText) -> Option<Vec<RangeHighlight>> {
        let reader = self.reader.as_ref()?;
        rendered
            .source()
            .get(reader.prefix..)?
            .starts_with(&*reader.body)
            .then(|| self.marks(rendered).into_iter().map(|(range, active)| RangeHighlight::new(range, c(if active { "comment_mark_active" } else { "comment_mark" }))).collect())
    }

    /// A selection settled in the reader, or went.
    pub fn selected(&mut self, selection: Option<&TextViewSelection>, cx: &mut Context<Self>) {
        let pick = selection.and_then(|selection| {
            let reader = self.reader.as_ref()?;
            let quoted = quoted(&reader.body, selection.source_range.clone()?, reader.prefix)?;
            Some(Pick { quoted, settled: Settled::of(selection, reader.state.read(cx)) })
        });
        if pick.is_some() || self.pick.is_some() {
            self.pick = pick;
            cx.notify();
        }
    }

    /// Opens the box for a new comment on the selected words. Answers whether there were any.
    pub fn comment_on_pick(&mut self, window: &mut Window, cx: &mut Context<Self>) -> bool {
        let rights = self.rights();
        if !rights.comment || !rights.live || self.typing(window, cx) {
            return false;
        }
        let (Some(reader), Some(pick)) = (&self.reader, &self.pick) else { return false };
        let Some(at) = pick.settled.shown_at(reader.state.read(cx)) else { return false };
        let writing = Writing::Start(Anchor::Text { quote: pick.quoted.quote.clone(), line: pick.quoted.lines.0 + reader.body_line - 1 });
        let float = Float::at(at, pick.settled.above);
        self.write_on(writing, "", Some(float), window, cx);
        true
    }

    /// Opens the box for a new thread on rows `start` to `end` of the file of the diff at `path`, whose diff the person read at `version`.
    /// Answers why it cannot.
    pub fn comment_on_rows(&mut self, path: &str, start: DiffRow, end: DiffRow, version: &str, window: &mut Window, cx: &mut Context<Self>) -> Result<(), String> {
        let rights = self.rights();
        if !self.diff || !rights.comment {
            return Err("You can read the diff, not comment on it".to_owned());
        }
        if let Some(held) = rights.held() {
            return Err(held.to_string());
        }
        let file = match &self.source {
            Source::Hosted(_) => path.to_owned(),
            Source::Joined(_) => self.diff_files.iter().find(|(_, listed)| *listed == path).map(|(id, _)| id.clone()).ok_or("The host no longer lists this file")?,
        };
        if fits(self.room.get()) {
            if self.width.hidden() {
                self.width.toggle();
            }
        } else {
            self.covers = true;
        }
        self.write_on(Writing::Start(Anchor::Diff { file, path: path.to_owned(), version: version.to_owned(), start, end }), "", None, window, cx);
        Ok(())
    }

    /// The rows of the open threads on the diff, each with whether its card is the active one. A resolved thread marks its rows only while
    /// it is the active one, and so does an outdated one, whose rows may now be others.
    pub fn diff_marks(&self) -> Vec<DiffMark> {
        let Some(board) = self.board.as_ref().filter(|_| self.diff) else { return Vec::new() };
        let shown = board.threads.iter().map(|thread| (thread, self.active.as_deref() == Some(&thread.id))).filter(|(thread, active)| (thread.resolved_by.is_none() && !thread.outdated) || *active);
        let mut marks: Vec<DiffMark> =
            shown.filter_map(|(thread, active)| Some(DiffMark { path: self.path_of(thread.file.as_deref()?), start: thread.span?.start.row(), end: thread.span?.end.row(), active })).collect();
        if let Some(Writing::Start(Anchor::Diff { path, start, end, .. })) = self.composer.as_ref().map(|composer| &composer.writing) {
            marks.push(DiffMark { path: path.clone(), start: *start, end: *end, active: true });
        }
        marks
    }

    fn path_of(&self, file: &str) -> String {
        self.diff_files.get(file).cloned().unwrap_or_else(|| file.to_owned())
    }

    fn rights(&self) -> Rights {
        Rights::of(&self.source, self.diff)
    }

    fn write_on(&mut self, writing: Writing, text: &str, float: Option<Float>, window: &mut Window, cx: &mut Context<Self>) {
        let placeholder = if matches!(writing, Writing::Reply { .. }) { "Write a reply" } else { "Write a comment" };
        let (input, submit) = comment_box::input(placeholder, Self::save, window, cx);
        if !text.is_empty() {
            input.update(cx, |input, cx| input.set_value(text.to_owned(), window, cx));
        }
        (self.pick, self.deleting) = (None, None);
        self.composers += 1;
        self.composer = Some(Composer { number: self.composers, writing, input, float, error: None, saving: false, _submit: submit });
        cx.notify();
    }

    fn close_composer(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.composer.take().is_some() {
            window.focus(&self.home, cx);
            cx.notify();
        }
    }

    fn save(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(composer) = self.composer.as_mut().filter(|composer| !composer.saving) else { return };
        let text = comment_box::typed(&composer.input, cx);
        if text.is_empty() {
            composer.error = Some("Write something first".to_owned());
            return cx.notify();
        }
        (composer.error, composer.saving) = (None, true);
        let number = composer.number;
        let act = match composer.writing.clone() {
            Writing::Start(Anchor::Text { quote, line }) => Act::Start { quote, line, text },
            Writing::Start(Anchor::Diff { file, version, start, end, .. }) => Act::StartDiff { file, version, start, end, text },
            Writing::Reply { thread } => Act::Reply { thread, text },
            Writing::Edit { thread, comment } => Act::Edit { thread, comment, text },
        };
        self.run(act, window, cx, move |this, result, window, cx| {
            let Some(composer) = this.composer.as_mut().filter(|composer| composer.number == number) else { return };
            match result {
                Ok(_) => this.close_composer(window, cx),
                Err(e) => (composer.error, composer.saving) = (Some(clean_message(&e.message)), false),
            }
        });
        cx.notify();
    }

    /// Makes the call for `act` away from this thread, then `done` with its answer unless another document was opened meanwhile.
    fn run(&mut self, act: Act, window: &mut Window, cx: &mut Context<Self>, done: impl FnOnce(&mut Self, Result<Value, RpcError>, &mut Window, &mut Context<Self>) + 'static) {
        let Some(document) = self.document.clone() else { return };
        let (op, params) = call_for(&self.source, &document, self.diff, act);
        let calls = self.calls.clone();
        let call = cx.background_executor().spawn(async move { calls.lifecycle(op, params) });
        cx.spawn_in(window, async move |this, cx| {
            let result = call.await;
            let _ = this.update_in(cx, |this, window, cx| {
                if this.document.as_ref() != Some(&document) {
                    return;
                }
                if result.is_ok() {
                    this.asked = None;
                }
                done(this, result, window, cx);
                this.follow(cx);
            });
        })
        .detach();
    }

    /// A change of one thread or comment, named by `key` while it is on its way. A refusal is the column's last line.
    fn change(&mut self, key: String, act: Act, window: &mut Window, cx: &mut Context<Self>) {
        if !self.rights().live || !self.busy.insert(key.clone()) {
            return;
        }
        self.note = None;
        self.run(act, window, cx, move |this, result, _, _| {
            this.busy.remove(&key);
            if let Err(e) = result {
                this.note = Some(Note { text: clean_message(&e.message), failed: true });
            }
        });
        cx.notify();
    }

    fn send(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let rights = self.rights();
        let Some(board) = self.board.as_ref().filter(|board| self.can_send(board, &rights)) else { return };
        let act = Act::Send { seen: board.revision };
        self.sending = true;
        self.note = None;
        self.run(act, window, cx, move |this, result, _, _| {
            this.sending = false;
            this.note = match result {
                // A guest's Send goes on: the threads carry its state.
                Ok(answer) => answer["threads"].as_u64().map(|count| {
                    let count = crate::confirm::count(count as usize, "thread");
                    let agent = shown_name(&rights.agent);
                    Note { text: if answer["item"].is_null() { format!("{count} for {agent} after this turn") } else { format!("Sent {count} to {agent}") }, failed: false }
                }),
                Err(e) => Some(Note { text: clean_message(&e.message), failed: true }),
            };
        });
        cx.notify();
    }

    fn can_send(&self, board: &Board, rights: &Rights) -> bool {
        rights.send && rights.live && board.to_send > 0 && !self.sending && !board.send.as_ref().is_some_and(|send| matches!(send.state.as_str(), "sending" | "waiting"))
    }

    /// A card was clicked: the reader scrolls to its words, which take the stronger mark.
    fn go_to(&mut self, id: &str, cx: &mut Context<Self>) {
        self.active = Some(id.to_owned());
        self.covers = false;
        let on_diff = self.board.as_ref().and_then(|board| board.thread(id)).filter(|_| self.diff).and_then(|thread| Some((thread.file.as_deref()?, thread.span?)));
        if let Some((file, span)) = on_diff {
            cx.emit(ThreadsEvent::ShowRow { path: self.path_of(file), row: span.start.row() });
        }
        if let (Some(reader), Some(thread)) = (&self.reader, self.board.as_ref().and_then(|board| board.thread(id))) {
            let state = reader.state.clone();
            let range = self.in_reader(reader, thread, &state.read(cx).rendered_text());
            if let Some(range) = range {
                state.update(cx, |state, cx| state.reveal_range(range, cx)).ok();
            }
        }
        cx.notify();
    }

    /// The bar's controls: the column's switch with the count of open threads, and Send for who may send.
    pub fn controls(&self, cx: &mut Context<Self>) -> AnyElement {
        if !self.source.has_threads() {
            return Empty.into_any_element();
        }
        let rights = self.rights();
        let none = Board::default();
        let board = self.board.as_ref().unwrap_or(&none);
        let open = board.threads.iter().filter(|thread| thread.resolved_by.is_none()).count();
        let shown = self.shows_column();
        let toggle = div()
            .id("share-threads-toggle")
            .debug_selector(|| "share-threads-toggle".into())
            .flex()
            .flex_none()
            .items_center()
            .gap(z(5.0))
            .h(z(28.0))
            .px(z(8.0))
            .rounded(z(tokens::radius::CONTROL))
            .when(shown, |d| d.bg(c("hover")))
            .text_size(z(tokens::text::BODY))
            .text_color(c("muted"))
            .cursor_pointer()
            .hover(|s| s.bg(c("hover")))
            .child(ui::icon(Icon::Message, 13.0, c("muted")))
            .child(open.to_string())
            .on_click(cx.listener(|this, _, _, cx| {
                if fits(this.room.get()) {
                    this.width.toggle();
                } else {
                    this.covers = !this.covers;
                }
                cx.notify();
            }))
            .tooltip(ui::tip(if shown { "Hide the comments" } else { "Show the comments" }));
        let send = rights.send.then(|| {
            let can = self.can_send(board, &rights);
            let agent = shown_name(&rights.agent);
            let waits = board.send.as_ref().map(|send| send.state.as_str());
            let tip: SharedString = match (rights.held(), waits) {
                (Some(held), _) => held,
                (_, Some("waiting")) => format!("Waiting for {}", rights.host_name).into(),
                _ if self.sending || waits == Some("sending") => "On its way".into(),
                _ if board.to_send == 0 && self.diff => format!("Nothing new for {agent}: select rows to comment on them").into(),
                _ if board.to_send == 0 => format!("Nothing new for {agent}: select text to comment on it").into(),
                _ => format!("Send {} to {agent}", crate::confirm::count(board.to_send, "thread")).into(),
            };
            let accent = c("accent");
            let tint = move |a: f32| Hsla { a, ..accent };
            div()
                .id("share-threads-send")
                .debug_selector(|| "share-threads-send".into())
                .flex()
                .flex_none()
                .items_center()
                .gap(z(6.0))
                .h(z(28.0))
                .pl(z(9.0))
                .pr(z(10.0))
                .rounded(z(tokens::radius::CONTROL))
                .border_1()
                .border_color(tint(0.4))
                .bg(tint(0.14))
                .text_size(z(tokens::text::BODY))
                .font_weight(FontWeight::MEDIUM)
                .text_color(c("focus"))
                .child(ui::icon(Icon::Send, 13.0, c("focus")))
                .child(board.to_send.to_string())
                .when(can, |d| d.cursor_pointer().hover(move |s| s.bg(tint(0.24))).on_click(cx.listener(|this, _, window, cx| this.send(window, cx))))
                .when(!can, |d| d.opacity(tokens::fade::DISABLED).cursor_default())
                .tooltip(ui::tip(tip))
        });
        div().flex().flex_none().items_center().gap(z(6.0)).child(toggle).children(send).into_any_element()
    }

    /// What floats over the reader: the Comment button at a selection, or the box a new comment is written in.
    pub fn overlay(&self, cx: &mut Context<Self>) -> Option<AnyElement> {
        if let Some(composer) = &self.composer {
            let Writing::Start(Anchor::Text { quote, line }) = &composer.writing else { return None };
            let editor = self.editor(composer, cx);
            return Some(comment_box::floating(composer.float?, &BOX, Some(format!("L{line}")), first_line(quote), editor, |this: &mut Self| this.composer.as_mut()?.float.as_mut(), cx));
        }
        let rights = self.rights();
        let (reader, pick) = (self.reader.as_ref()?, self.pick.as_ref().filter(|_| rights.comment && rights.live)?);
        let at = pick.settled.shown_at(reader.state.read(cx))?;
        let button = selection_button::Float { id: "share-thread-pick", icon: Icon::Message, label: "Comment", tip: "Everyone in the share sees it (C)" };
        Some(selection_button::button(
            button,
            at,
            pick.settled.above,
            cx.listener(|this, _, window, cx| {
                this.comment_on_pick(window, cx);
            }),
        ))
    }

    fn editor(&self, composer: &Composer, cx: &mut Context<Self>) -> Div {
        composer.input.update(cx, |input, _| input.set_editor_style(ui::input_style()));
        let (save, verb) = match composer.writing {
            Writing::Start(_) => ("Comment", "comment"),
            Writing::Reply { .. } => ("Reply", "reply"),
            Writing::Edit { .. } => ("Save", "save"),
        };
        let editor = Editor { input: &composer.input, names: &BOX, save, verb, error: composer.error.clone(), saving: composer.saving };
        comment_box::editor(editor, Self::close_composer, Self::save, cx)
    }

    fn shows_column(&self) -> bool {
        self.source.has_threads() && if fits(self.room.get()) { !self.width.hidden() } else { self.covers }
    }

    /// `reader` with the column at its right edge when `on`, or over it where both do not fit.
    pub fn beside(&self, reader: Div, on: bool, cx: &mut Context<Self>) -> Div {
        let (room, view) = (self.room.clone(), cx.entity().downgrade());
        let measure = canvas(
            move |bounds, _, cx| {
                if fits(room.replace(bounds.size.width)) != fits(bounds.size.width) {
                    cx.defer(move |cx| {
                        let _ = view.update(cx, |_, cx| cx.notify());
                    });
                }
            },
            |_, _, _, _| {},
        );
        div().relative().flex().flex_1().min_w_0().h_full().child(measure.absolute().size_full()).child(reader).children(if on { self.column(cx) } else { None })
    }

    fn column(&self, cx: &mut Context<Self>) -> Option<AnyElement> {
        if !self.shows_column() {
            return None;
        }
        let rights = self.rights();
        let mut cards: Vec<AnyElement> = Vec::new();
        let threads = self.board.as_ref().map_or(&[][..], |board| &board.threads);
        if let Some(composer) = self.composer.as_ref() {
            if let Writing::Start(Anchor::Diff { path, start, end, .. }) = &composer.writing {
                cards.push(card().debug_selector(|| "share-thread-new".into()).child(diff_place(path, *start, *end)).child(self.editor(composer, cx)).into_any_element());
            }
        }
        // The thread or comment of this box was deleted: its words stay until the person closes it.
        if let Some(composer) = self.composer.as_ref().filter(|composer| !self.has_place(composer, threads)) {
            let why = div().text_size(z(tokens::text::DETAIL)).text_color(c("dim")).child("The comment was deleted while you wrote");
            cards.push(card().child(why).child(self.editor(composer, cx)).debug_selector(|| "share-thread-orphan".into()).into_any_element());
        }
        let shown = if self.all { threads.len() } else { threads.len().min(CARDS) };
        cards.extend(threads[..shown].iter().enumerate().map(|(ix, thread)| self.card(ix, thread, &rights, cx)));
        if shown < threads.len() {
            cards.push(
                link("share-threads-more", format!("Show {} more", threads.len() - shown))
                    .on_click(cx.listener(|this, _, _, cx| {
                        this.all = true;
                        cx.notify();
                    }))
                    .into_any_element(),
            );
        }
        let list = div().id("share-threads-list").flex().flex_col().flex_1().min_h_0().overflow_y_scroll().track_scroll(&self.scroll);
        let list = if cards.is_empty() {
            let (title, body) = match (&self.board, rights.comment) {
                (None, _) if self.failed.is_none() => (ui::load::LOADING, None),
                (_, true) if self.diff => ("No comments yet", Some("Select rows of the diff to comment on them.".into())),
                (_, true) => ("No comments yet", Some("Select text to comment on it.".into())),
                _ => ("No comments yet", None),
            };
            list.child(ui::empty_state(title, body))
        } else {
            list.gap(z(8.0)).px(z(12.0)).py(z(10.0)).children(cards)
        };
        let panel = if fits(self.room.get()) { self.width.panel("share-threads-edge", |this: &mut Self| &mut this.width, cx) } else { div().absolute().inset_0().occlude().bg(c("background")) };
        Some(
            panel
                .debug_selector(|| "share-threads".into())
                .flex()
                .flex_col()
                .child(list)
                .child(self.foot(threads, &rights))
                .when(self.width.resizing(), |d| d.child(SideWidth::drag_listener(|this: &mut Self| &mut this.width, cx)))
                .into_any_element(),
        )
    }

    fn has_place(&self, composer: &Composer, threads: &[Thread]) -> bool {
        match &composer.writing {
            Writing::Start(_) => true,
            Writing::Reply { thread } => threads.iter().any(|one| one.id == *thread),
            Writing::Edit { thread, comment } => threads.iter().any(|one| one.id == *thread && one.comments.iter().any(|one| one.id == *comment && !one.deleted)),
        }
    }

    /// The column's last line, always there so that it moves nothing: what came of the last action, else how many threads there are.
    fn foot(&self, threads: &[Thread], rights: &Rights) -> AnyElement {
        let send = self.board.as_ref().and_then(|board| board.send.as_ref());
        let (text, failed) = match (&self.note, send, &self.failed, rights.held()) {
            (Some(note), ..) => (note.text.clone(), note.failed),
            (_, _, _, Some(held)) => (held.to_string(), false),
            (_, Some(send), ..) => match send.state.as_str() {
                "sending" => ("Sending to the agent".to_owned(), false),
                "waiting" => (format!("Waiting for {} to approve your Send", rights.host_name), false),
                _ => (refused_send(send.why.as_deref(), &rights.host_name), true),
            },
            (_, _, Some(e), _) => (format!("Couldn't read the comments: {e}"), true),
            _ => {
                let resolved = threads.iter().filter(|thread| thread.resolved_by.is_some()).count();
                (format!("{} open, {resolved} resolved", threads.len() - resolved), false)
            }
        };
        div()
            .id("share-threads-foot")
            .debug_selector(|| "share-threads-foot".into())
            .flex()
            .flex_none()
            .items_center()
            .h(z(tokens::size::LIST_ROW))
            .px(z(12.0))
            .border_t_1()
            .border_color(c("border"))
            .text_size(z(tokens::text::DETAIL))
            .text_color(if failed { ui::danger() } else { c("dim") })
            .child(div().min_w_0().truncate().child(text.clone()))
            .tooltip(ui::tip(text))
            .into_any_element()
    }

    /// One thread: the words it is about, its comments, and Reply and Resolve for who may. A resolved one stays in its place, faded.
    fn card(&self, ix: usize, thread: &Thread, rights: &Rights, cx: &mut Context<Self>) -> AnyElement {
        let resolved = thread.resolved_by.as_ref();
        let active = self.active.as_deref() == Some(thread.id.as_str());
        let writing = self.composer.as_ref().filter(|composer| composer.writing.thread() == Some(thread.id.as_str()));
        let go = thread.id.clone();
        let on_diff = thread.file.as_deref().zip(thread.span).filter(|_| self.diff);
        let place = match on_diff {
            Some((file, span)) => diff_place(&self.path_of(file), span.start.row(), span.end.row()),
            None => div()
                .flex()
                .items_center()
                .gap(z(8.0))
                .min_w_0()
                .child(div().flex_1().min_w_0().truncate().text_size(z(tokens::text::DETAIL)).text_color(c("dim")).child(first_line(&thread.quote)))
                .when(thread.outdated, |d| d.child(ui::chip("Outdated", None, Tone::Neutral)))
                .when(resolved.is_some(), |d| d.child(ui::chip("Resolved", None, Tone::Neutral)))
                .child(div().flex_none().font_family(ui::mono()).text_size(z(tokens::text::CAPTION)).text_color(c("dim")).child(format!("L{}", thread.line))),
        };
        let place = place
            .when(on_diff.is_some() && thread.outdated, |d| d.child(ui::chip("Outdated", None, Tone::Neutral)))
            .when(on_diff.is_some() && resolved.is_some(), |d| d.child(ui::chip("Resolved", None, Tone::Neutral)));
        let tip = resolved.map(|by| format!("Resolved by {}", shown_name(&by.name)));
        let editing = writing.is_some_and(|composer| matches!(composer.writing, Writing::Edit { .. }));
        let hidden = if editing || self.whole.contains(&thread.id) { 0 } else { thread.comments.len().saturating_sub(COMMENTS) };
        let mut comments: Vec<AnyElement> = Vec::new();
        for (at, comment) in thread.comments.iter().enumerate().filter(|(at, _)| *at == 0 || *at > hidden) {
            comments.push(self.comment((ix, at), thread, comment, rights, cx));
            if at == 0 && hidden > 0 {
                let whole = thread.id.clone();
                let more =
                    link(("share-thread-earlier", ix), format!("Show {hidden} more")).debug_selector(move || format!("share-thread-earlier-{ix}")).on_click(cx.listener(move |this, _, _, cx| {
                        cx.stop_propagation();
                        this.whole.insert(whole.clone());
                        cx.notify();
                    }));
                comments.push(div().flex().child(more).into_any_element());
            }
        }
        let card = card()
            .id(("share-thread", ix))
            .debug_selector(move || format!("share-thread-{ix}"))
            .when(active, |d| d.border_color(Hsla { a: 0.45, ..c("accent") }))
            .cursor_pointer()
            .hover(|s| s.bg(c("hover")))
            .on_click(cx.listener(move |this, _, _, cx| this.go_to(&go, cx)))
            .child(
                // Its words fade and its buttons do not: Reopen must read as something to click.
                div()
                    .id(("share-thread-body", ix))
                    .flex()
                    .flex_col()
                    .gap(z(8.0))
                    .when(resolved.is_some(), |d| d.opacity(tokens::fade::INACTIVE))
                    .child(place)
                    .children(comments)
                    .when_some(tip, |d, tip| d.tooltip(ui::tip(tip))),
            );
        if let Some(composer) = writing.filter(|composer| matches!(composer.writing, Writing::Reply { .. })) {
            return card.child(self.editor(composer, cx).debug_selector(move || format!("share-thread-reply-editor-{ix}"))).into_any_element();
        }
        if !rights.comment {
            return card.into_any_element();
        }
        let held = rights.held();
        let off = held.is_some() || self.busy.contains(&thread.id);
        let (reply, change, reopen) = (thread.id.clone(), thread.id.clone(), resolved.is_some());
        let hold = |d: Stateful<Div>, off: bool| d.when(off, |d| d.opacity(tokens::fade::DISABLED)).when_some(held.clone(), |d, held| d.tooltip(ui::tip(held)));
        card.child(
            div()
                .flex()
                .items_center()
                .child(hold(link(("share-thread-reply", ix), "Reply"), held.is_some()).debug_selector(move || format!("share-thread-reply-{ix}")).on_click(cx.listener(move |this, _, window, cx| {
                    cx.stop_propagation();
                    if this.rights().live {
                        this.write_on(Writing::Reply { thread: reply.clone() }, "", None, window, cx);
                    }
                })))
                .child(div().flex_1())
                .when(rights.can_resolve(thread), |d| {
                    d.child(hold(link(("share-thread-resolve", ix), if reopen { "Reopen" } else { "Resolve" }), off).debug_selector(move || format!("share-thread-resolve-{ix}")).on_click(
                        cx.listener(move |this, _, window, cx| {
                            cx.stop_propagation();
                            this.change(change.clone(), Act::Resolve { thread: change.clone(), reopen }, window, cx);
                        }),
                    ))
                }),
        )
        .into_any_element()
    }

    fn comment(&self, (ix, at): (usize, usize), thread: &Thread, comment: &Comment, rights: &Rights, cx: &mut Context<Self>) -> AnyElement {
        let key = (thread.id.clone(), comment.id.clone());
        let name = if comment.deleted { "Deleted comment".to_owned() } else { shown_name(&comment.by.name) };
        // An agent the host's daemon could not name is only the badge.
        let nameless = comment.by.kind == Kind::Agent && !comment.deleted && name == "agent";
        let when = if comment.edited { format!("{}, edited", ui::time::ago_ms(comment.at as i64)) } else { ui::time::ago_ms(comment.at as i64) };
        let head = div()
            .flex()
            .items_center()
            .gap(z(6.0))
            .h(z(20.0))
            .min_w_0()
            .when(!nameless, |d| d.child(div().min_w_0().truncate().text_size(z(tokens::text::BODY)).font_weight(FontWeight::SEMIBOLD).text_color(c("foreground")).child(name)))
            .when(comment.by.kind == Kind::Agent && !comment.deleted, |d| d.child(ui::chip("Agent", None, Tone::Neutral)))
            .when(!comment.deleted, |d| d.child(div().flex_none().text_size(z(tokens::text::CAPTION)).text_color(c("dim")).child(when)))
            .child(div().flex_1())
            .children(self.own_controls((ix, at), &key, comment, rights, cx));
        let block = div().group("share-comment").flex().flex_col().gap(z(4.0)).min_w_0().when(at > 0, |d| d.pl(z(10.0)).border_l_1().border_color(c("border"))).child(head);
        let writing = self.composer.as_ref().filter(|composer| matches!(&composer.writing, Writing::Edit { thread, comment } if (thread, comment) == (&key.0, &key.1)));
        match writing {
            Some(composer) if !comment.deleted => block.child(self.editor(composer, cx)).into_any_element(),
            _ if comment.deleted => block.into_any_element(),
            _ => {
                let body = Body::new(format!("share-comment-{}-{}", key.0, key.1), comment.text.clone())
                    .hard_breaks(true)
                    .from_machine(Some(conversation_session(self.source.share())))
                    .images(self.pictures.resolver());
                block.child(div().text_size(z(tokens::text::BODY)).text_color(c("foreground")).min_w_0().child(body)).into_any_element()
            }
        }
    }

    /// Edit and Delete of a comment, which show under the pointer. Delete asks once more in the same place, with Keep where Delete was, so a
    /// double click deletes nothing.
    fn own_controls(&self, (ix, at): (usize, usize), key: &(String, String), comment: &Comment, rights: &Rights, cx: &mut Context<Self>) -> Option<AnyElement> {
        let (edit, delete) = (rights.can_edit(comment), rights.can_delete(comment));
        if !rights.live || !delete || self.busy.contains(&comment_key(key)) {
            return None;
        }
        let number = ix * 1_000 + at;
        let row = div().flex().flex_none().items_center().gap(z(2.0));
        if self.deleting.as_ref() == Some(key) {
            let gone = key.clone();
            return Some(
                row.gap(z(10.0))
                    .child(link(("share-comment-delete-yes", number), "Delete").debug_selector(move || format!("share-comment-delete-yes-{ix}-{at}")).text_color(ui::danger()).on_click(cx.listener(
                        move |this, _, window, cx| {
                            cx.stop_propagation();
                            this.deleting = None;
                            this.change(comment_key(&gone), Act::Delete { thread: gone.0.clone(), comment: gone.1.clone() }, window, cx);
                        },
                    )))
                    .child(link(("share-comment-delete-no", number), "Keep").debug_selector(move || format!("share-comment-delete-no-{ix}-{at}")).on_click(cx.listener(|this, _, _, cx| {
                        cx.stop_propagation();
                        this.deleting = None;
                        cx.notify();
                    })))
                    .into_any_element(),
            );
        }
        let button = |id: &'static str, icon: Icon, tip: &'static str| {
            div()
                .id((id, number))
                .debug_selector(move || format!("{id}-{ix}-{at}"))
                .flex()
                .flex_none()
                .items_center()
                .justify_center()
                .size(z(20.0))
                .rounded(z(tokens::radius::SM))
                .cursor_pointer()
                .hover(|s| s.bg(c("hover")))
                .child(ui::icon(icon, 12.0, c("muted")))
                .tooltip(ui::tip(tip))
        };
        let (own, text, ask) = (key.clone(), comment.text.clone(), key.clone());
        let row = row
            .when(edit, |d| {
                d.child(button("share-comment-edit", Icon::Pencil, "Edit").on_click(cx.listener(move |this, _, window, cx| {
                    cx.stop_propagation();
                    this.write_on(Writing::Edit { thread: own.0.clone(), comment: own.1.clone() }, &text, None, window, cx);
                })))
            })
            .child(button("share-comment-delete", Icon::Trash, "Delete").on_click(cx.listener(move |this, _, _, cx| {
                cx.stop_propagation();
                this.deleting = Some(ask.clone());
                cx.notify();
            })));
        Some(ui::hover_only(row, "share-comment").into_any_element())
    }
}

/// The heading of a thread on the diff: the file and its rows.
fn diff_place(path: &str, start: DiffRow, end: DiffRow) -> Div {
    div()
        .flex()
        .items_center()
        .gap(z(8.0))
        .min_w_0()
        .child(div().flex_1().min_w_0().truncate().font_family(ui::mono()).text_size(z(tokens::text::DETAIL)).text_color(c("dim")).child(path.to_owned()))
        .child(div().flex_none().font_family(ui::mono()).text_size(z(tokens::text::CAPTION)).text_color(c("dim")).child(rows_label(start, end)))
}

/// Whether the text and the column have room side by side in `room`.
fn fits(room: Pixels) -> bool {
    room == Pixels::ZERO || room >= z(SIDE_BY_SIDE)
}

fn comment_key((thread, comment): &(String, String)) -> String {
    format!("{thread}#{comment}")
}

fn card() -> Div {
    div().flex().flex_col().flex_none().gap(z(8.0)).px(z(14.0)).py(z(12.0)).rounded(z(tokens::radius::LG)).border_1().border_color(c("border")).bg(c("surface"))
}

fn link(id: impl Into<ElementId>, label: impl Into<SharedString>) -> Stateful<Div> {
    div()
        .id(id.into())
        .px(z(4.0))
        .mx(z(-4.0))
        .rounded(z(tokens::radius::SM))
        .text_size(z(tokens::text::DETAIL))
        .text_color(c("muted"))
        .cursor_pointer()
        .hover(|s| s.bg(c("hover")).text_color(c("foreground")))
        .child(label.into())
}

/// The first words of a quote, as one line.
fn first_line(quote: &str) -> String {
    clean_message(quote.lines().find(|line| !line.trim().is_empty()).unwrap_or_default())
}

#[cfg(test)]
#[path = "threads_tests.rs"]
mod tests;
