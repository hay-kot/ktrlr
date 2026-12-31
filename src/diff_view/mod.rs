//! A session's diff as a pane (`{ "view": "diff", "props": { "machine", "session", "target"? } }`),
//! after Hive's Changes view: a changed-files rail beside every file in one stream, with sticky
//! file headers, syntax colors and each file's state. Review-only: no stage, unstage or commit
//! (Hayden, #26). It reads through the daemon's `diff.*` ops on the session's machine and reads
//! again on that session's `diff.changed` event, never on a timer.

pub mod card;
mod commit_bar;
pub mod data;
pub mod inline;
mod overview;
mod publish;
pub mod search;
pub mod stream;
mod text_select;

use crate::ui::tokens;
use std::cell::Cell;
use std::collections::{HashMap, HashSet};
use std::rc::Rc;
use std::sync::Arc;

use gpui::prelude::FluentBuilder as _;
use gpui::*;
use gpui_base::input::{InputEvent, InputState, TextareaState};
use serde_json::{Value, json};

use crate::settings::{self, color as c, z};
use crate::status::FileChange;
use crate::ui::mono;
use crate::ui::select::{Select, SelectEvent, SelectItem};
use crate::ui::side_width::{self, SideWidth, Size, Spec};
use crate::ui::{self, Icon, file_tree, shell, sidebar_icons};
use card::CardHead;
use data::{
    Base, ChangedFile, Changes, Comment, CommentKind, CommentStatus, CommentWrite, CommitInfo, DiffSource, Dismiss, FileDiff, ReviewState, Row, RowKind, SendRequest, SendTarget, Severity, Side,
    Standing, Target, ViewedMarks,
};
use overview::ThreadCode;
use stream::{At, Expanded, Extras, Item, Note, Placed, RailRow, Spans, Step};
use text_select::{Column, TextHook, TextPos, TextSelection};

pub const VIEW: &str = "diff";

/// The changed-files tree on the pane's left: resizes and folds away as Drive's tree does, and
/// every diff pane keeps the same width.
const RAIL: Spec = Spec { key: "diff.rail", side: side_width::Side::Left, default: Size::Px(shell::SIDEBAR), min: 180.0, max_share: 0.5 };
const OVERVIEW_FACTS: Spec = Spec { key: "diff.overview_facts", side: side_width::Side::Right, default: Size::Px(260.0), min: 200.0, max_share: 0.45 };
const HEADER: f32 = 32.0;
/// What the walk's bar covers of the stream's bottom edge.
const WALK_BAR_ROOM: f32 = 56.0;

#[derive(Clone, Copy)]
struct Nudge {
    ix: usize,
    /// The list has laid out once with `ix` at its top, so it measured the items above it.
    laid_out: bool,
}

/// What the view asks the window to do: the window owns the pane's props.
pub enum DiffEvent {
    /// Keep this view state in the pane's props (`target`, `split`), so the tab reopens with it.
    Keep(&'static str, Value),
    /// A toast to show over the window: its notification, as a mod's `notify` takes it.
    Toast(Value),
    /// A window command to run with these args, such as `file.edit`; the window adds the pane.
    Run(&'static str, Value),
    /// Show the terminal a review was sent to (its address, with its machine), as Hive does after a send.
    Reveal(String),
}

impl EventEmitter<DiffEvent> for DiffView {}

/// An open agent comment as the stream and the walk see it.
#[derive(Clone, Debug)]
struct CardInfo {
    comment: Comment,
    author: String,
    agent: String,
    /// The rows it points at no longer read as the agent quoted them, or left the diff.
    outdated: bool,
}

/// What an open comment box is for.
#[derive(Clone, Debug, PartialEq)]
enum Purpose {
    /// New comment on rows of one side of a file; `version` is the file diff the person read.
    Lines { path: String, side: Side, start: u32, end: u32, version: String },
    /// New comment on a whole file. `version` is empty when no text diff was read (a binary file, or one not read yet).
    File { path: String, version: String },
    /// A reply to an open agent comment.
    Reply { parent: String },
    /// New text for a draft comment.
    Edit { id: String },
}

impl Purpose {
    fn name(&self) -> &'static str {
        match self {
            Purpose::Lines { .. } => "lines",
            Purpose::File { .. } => "file",
            Purpose::Reply { .. } => "reply",
            Purpose::Edit { .. } => "edit",
        }
    }
}

/// A share's Diff pane: the share's threads beside the stream in place of the review, on the session's branch diff, which no one switches.
struct ShareMode {
    /// The app's id of the share, with its machine.
    id: String,
    threads: Entity<crate::sharing::threads::Threads>,
    /// A guest's pane reads the host's diff through its daemon: no more lines, no viewed marks, no editor. It names the files by the
    /// host's ids, which the threads need.
    guest: Option<Arc<crate::sharing::diff::SharedDiffSource>>,
}

/// Why a share's Diff pane writes no review comment.
const SHARED_REVIEW: &str = "Comments here are the share's: select rows to start one";

/// A place in the stream that outlives a rebuild: its item, that item's file, and how far into the item the view starts.
struct Place {
    item: Item,
    path: String,
    offset: Pixels,
}

impl Place {
    /// Where the place is in a stream of `items`. A line that left the stream gives its file's header.
    fn find(&self, items: &[Item], files: &[ChangedFile]) -> Option<ListOffset> {
        let file = files.iter().position(|f| f.path == self.path)?;
        let item = self.item.in_file(file);
        match items.iter().position(|i| i.same_line(&item)) {
            Some(item_ix) => Some(ListOffset { item_ix, offset_in_item: self.offset }),
            None => items.iter().position(|i| *i == Item::Header(file)).map(|item_ix| ListOffset { item_ix, offset_in_item: px(0.0) }),
        }
    }
}

/// An open comment box on its way into view. Heights are known only once the list laid the items out, so each step waits a
/// frame, and the steps are counted so a box that cannot fit ends the wait.
#[derive(Clone, Copy)]
struct BoxReveal {
    laid_out: bool,
    steps_left: u8,
}

impl BoxReveal {
    const START: BoxReveal = BoxReveal { laid_out: false, steps_left: 5 };
}

/// How far to scroll down (up when negative) to show `bounds` between `from` and `to`. Its top wins when it does not fit.
fn out_of_view(bounds: Bounds<Pixels>, from: Pixels, to: Pixels) -> Pixels {
    if bounds.bottom() > to { (bounds.bottom() - to).min(bounds.top() - from) } else { (bounds.top() - from).min(px(0.0)) }
}

/// The one comment box that is open.
struct Composer {
    purpose: Purpose,
    input: Entity<TextareaState>,
    /// Why the last save failed.
    error: Option<String>,
    busy: bool,
    _submit: Subscription,
}

/// Rows a person drags over: one side of one file, between two lines.
#[derive(Clone, Debug, PartialEq)]
struct Selection {
    path: String,
    side: Side,
    anchor: u32,
    head: u32,
    /// The button is still down.
    dragging: bool,
}

impl Selection {
    fn span(&self) -> (u32, u32) {
        (self.anchor.min(self.head), self.anchor.max(self.head))
    }

    fn covers(&self, path: &str, coord: (Side, u32)) -> bool {
        let (from, to) = self.span();
        self.path == path && coord.0 == self.side && (from..=to).contains(&coord.1)
    }
}

/// A file's menu: from its header's ⋮ button, or a right-click on the header or its row in the changed-files list.
#[derive(Clone, Debug, PartialEq)]
struct FileMenu {
    path: String,
    at: ui::MenuAt,
}

/// The note box of Send with a note.
struct NoteBox {
    input: Entity<TextareaState>,
    _submit: Subscription,
}

/// Whether a read has no answer yet. Daemon news in the meantime is held until it has: a daemon that starts sends many
/// events before it answers, and a read for each filled the queue of calls (t-olm826zd).
#[derive(Default)]
struct Reading {
    running: bool,
    news: bool,
}

impl Reading {
    fn start(&mut self) {
        *self = Reading { running: true, news: false };
    }

    /// Whether a read runs. The news that asks is then held for `end`.
    fn holds_news(&mut self) -> bool {
        self.news |= self.running;
        self.running
    }

    /// Whether news came during the read.
    fn end(&mut self) -> bool {
        std::mem::take(self).news
    }
}

/// What a command on a pane nobody has seen waits for: one answer of each kind. Reads that news starts meanwhile do not count, or
/// an agent that keeps writing would hold the command for as long as it writes.
struct FirstRead {
    /// Dropping it wakes the commands.
    ended: (async_channel::Sender<()>, async_channel::Receiver<()>),
    /// The `diff.changes` answer for the target is still to come. A new target asks again.
    list: bool,
    /// The `diff.files` answers still to come of those that list asked for.
    files: usize,
    reviews: bool,
}

pub struct DiffView {
    session: String,
    target: Target,
    source: Arc<dyn DiffSource>,
    changes: Option<Changes>,
    /// The branch's commits, oldest first: a review steps through them as they were written. They stay while another comparison is
    /// read, so the commit bar does not come and go with each step.
    commits: Vec<CommitInfo>,
    /// `commits` are the branch's own. Without a base to compare with they are HEAD's recent history, which has no first commit to count from.
    commits_of_branch: bool,
    /// The last comparison had files: the rail keeps its place while the next one is read.
    had_files: bool,
    /// The last read failed; a diff read before it stays on screen.
    error: Option<String>,
    /// Each read of `diff.changes` gets a number, and answers for an older one are dropped.
    read: u64,
    reading: Reading,
    /// The pane reads nothing until its first draw, or until a command needs it: a relaunch restores every session's diff, and
    /// the ones nobody looks at filled the queue the shown one waits in (t-04bkriaq).
    waiting: bool,
    first_read: Option<FirstRead>,
    loaded: HashMap<String, FileDiff>,
    /// The `WINDOW`s of files asked for during this read.
    asked: HashSet<usize>,
    /// Syntax colors by path, for the file version they were made from; None while they are made.
    spans: HashMap<String, (String, Option<Arc<Spans>>)>,
    /// Unchanged lines opened between hunks, and the gaps being read.
    expanded: Expanded,
    opening: HashSet<(String, usize, Step)>,
    items: Vec<Item>,
    list: ListState,
    tree: bool,
    rail: SideWidth,
    /// The facts column of the Overview page.
    overview_facts: SideWidth,
    closed: HashSet<String>,
    folded: HashSet<String>,
    isolate: Option<String>,
    /// The old and new sides side by side.
    split: bool,
    /// What the shared `diff.wrap` said when this pane last drew; a change remeasures the rows.
    wrap_drawn: bool,
    /// How far the code is scrolled sideways while lines do not wrap, in drawn pixels.
    hscroll: Pixels,
    /// The widest line of the stream, in characters, as the stream shows it.
    longest_line: usize,
    /// The session's viewed marks, as the daemon last answered or the person just set them.
    viewed: ViewedMarks,
    /// Marks the stream folded already, so a file the person opens again stays open.
    folded_for: HashSet<(String, String)>,
    hide_viewed: bool,
    /// Why the last viewed mark did not save.
    viewed_error: Option<String>,
    search: Entity<InputState>,
    query: String,
    matches: Vec<search::Match>,
    /// Match indexes by stream item, for drawing.
    marks: HashMap<usize, Vec<usize>>,
    /// The match the person stepped to, and its line and range: a new stream finds it again by them.
    current: Option<usize>,
    shown_match: Option<(Item, std::ops::Range<usize>)>,
    /// The file the keys or the rail last went to. The stream cannot always bring it to the top (the
    /// last files fit on screen), so the keys step from it until the person scrolls.
    cursor: Option<usize>,
    /// `daemon::diff_changes` when this view last read.
    seen: u64,
    /// The session's open agent reviews as the daemon last said.
    reviews: Option<ReviewState>,
    /// `daemon::review_changes` when this view last read the reviews.
    reviews_seen: u64,
    /// Each read of the reviews gets a number, and answers for an older one are dropped.
    review_read: u64,
    reviews_reading: Reading,
    /// Why the last review call failed; shown until the next one works.
    review_error: Option<String>,
    /// The last read of the reviews failed: the next daemon news reads them again.
    reviews_failed: bool,
    /// The reviews as last read have one the person has not seen. The next draw marks it, as only a pane on screen is drawn.
    unseen: bool,
    /// Open agent comments of the files in the diff, in the order a walk takes them. Empty outside the Branch comparison, where cards are not drawn.
    cards: Vec<CardInfo>,
    /// The Markdown of review summaries (`rv:<id>`) and comments (their id).
    markdown: HashMap<String, String>,
    /// The person's draft comments, replies included, in the draft's order.
    drafts: Vec<Comment>,
    /// The drafts the Overview lists: those that are not drawn in place or under an agent card.
    unplaced: Vec<usize>,
    /// The Overview page shows in place of the diff (Hive's Overview, opened from the row above the files).
    overview: bool,
    /// The pane already picked between the Overview and the diff: the first review read did, or the person moved. Until then
    /// the first review read opens the Overview when it has something to read (Hayden, t-of731kkz).
    overview_settled: bool,
    overview_scroll: ScrollHandle,
    /// The Overview's width as last drawn: below a width its facts column stacks into the page.
    overview_width: Rc<Cell<Pixels>>,
    /// The Overview's Commits section is folded.
    commits_folded: bool,
    /// The Overview's Earlier rounds section is open. It starts folded: those comments are history, not work.
    earlier_open: bool,
    /// Commits whose message body the Overview shows.
    open_commits: HashSet<String>,
    /// Resolved threads the Overview shows open.
    open_resolved: HashSet<String>,
    /// The rows each agent comment's thread embeds on the Overview, by comment id.
    thread_code: HashMap<String, ThreadCode>,
    /// The theme's syntax colors the spans were made with; a theme switch makes them again.
    syntax_colors: HashMap<String, Hsla>,
    composer: Option<Composer>,
    box_reveal: Option<BoxReveal>,
    /// The same for the box as the Overview draws it. Apart from `box_reveal`, which waits for the diff to be back.
    overview_reveal: Option<BoxReveal>,
    /// Where the person read when the comment box opened. None once they moved the stream themselves.
    return_to: Option<Place>,
    /// Where the last frame drew the comment box's text and buttons.
    composer_drawn: Rc<Cell<Option<Bounds<Pixels>>>>,
    selection: Option<Selection>,
    /// Text the person dragged over in the code, to copy. Line comments use `selection`; the two never show together.
    text_selection: Option<TextSelection>,
    sending: bool,
    /// How many comments the last send typed into the agent.
    last_sent: Option<u32>,
    send_menu: bool,
    /// The keyboard cursor of whichever of the two menus is open.
    menu_list: ui::MenuList,
    /// The open menu of one file's header.
    file_menu: Option<FileMenu>,
    note: Option<NoteBox>,
    /// The Post to GitHub dialog.
    publish: Option<publish::PublishDialog>,
    publish_seq: u64,
    anchors: ui::Anchors,
    /// The card the walk is on, by its place in `cards`.
    walk: Option<usize>,
    /// The walk's card is not in the stream yet (its file is still being read): scroll to it when it is.
    walk_pending: bool,
    /// The file to show once the change list it is in arrives (`diff.target` with a path).
    reveal_pending: Option<String>,
    /// The row a thread card asked for, by file and line, while its file is still being read: scrolled to when it is.
    row_pending: Option<(String, (Side, u32))>,
    /// Counts the rebuilds of the stream, so `thread_rows` is worked out again only when the marks or the stream change.
    rebuilds: u64,
    /// The rows the share's threads cover, by file and hunk, as (first row, last row, active), and the marks and rebuild they are of.
    thread_rows: HashMap<(String, usize), Vec<(usize, usize, bool)>>,
    thread_rows_of: Option<(Vec<crate::sharing::threads::DiffMark>, u64)>,
    /// The item a scroll put at the top, still to move down from under the sticky header.
    nudge: Option<Nudge>,
    base_picker: Entity<Select>,
    /// The second pick: the ref a branch diff compares with, or the commit to show.
    ref_picker: Entity<Select>,
    /// The checkout's branch refs, read when the pane opens.
    refs: Vec<String>,
    /// The last read of the refs failed: the next daemon news reads them again.
    refs_failed: bool,
    refs_reading: Reading,
    share: Option<ShareMode>,
    /// Files one read asks for (`DiffSource::window`).
    window: usize,
    /// The stream items the list showed last.
    visible: std::ops::Range<usize>,
    focus: FocusHandle,
    _watch: Task<()>,
    _subscriptions: Vec<Subscription>,
}

fn status_color(file: &ChangedFile) -> Hsla {
    c(FileChange::parse(file.letter()).unwrap_or(FileChange::Modified).token())
}

fn short_ref(r: &str) -> String {
    r.trim_start_matches("refs/heads/").trim_start_matches("refs/remotes/").to_owned()
}

fn short_id(id: &str) -> String {
    id.chars().take(7).collect()
}

/// What the toolbar says the diff compares, from what the daemon resolved.
pub fn target_label(changes: &Changes) -> String {
    let target = &changes.resolved;
    match target.base {
        Base::Branch => {
            let against = target.against.as_deref().map(short_ref).unwrap_or_else(|| changes.default_branch.clone());
            if against.is_empty() { "Branch".into() } else { format!("Branch against {against}") }
        }
        Base::Uncommitted => "Uncommitted".into(),
        Base::Staged => "Staged".into(),
        Base::Unstaged => "Unstaged".into(),
        Base::LastCommit => "Last commit".into(),
        Base::Commit => match target.commit.as_deref() {
            Some(id) => format!("Commit {}", short_id(id)),
            None => "Commit".into(),
        },
        Base::Turn => "A turn".into(),
    }
}

impl crate::ui::side_width::OwnSidebar for DiffView {
    fn fold_sidebar(&mut self, hidden: Option<bool>, cx: &mut Context<Self>) {
        if self.rail.fold(hidden) {
            cx.notify();
        }
    }

    #[cfg(test)]
    fn sidebar_hidden(&self) -> bool {
        self.rail.hidden()
    }
}

impl DiffView {
    pub fn from_props(props: &Value, source: Arc<dyn DiffSource>, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let session = props["session"].as_str().unwrap_or_default().to_owned();
        let mut view = Self::new(session, Target::from_props(props), source, window, cx);
        view.split = props["split"].as_bool() == Some(true);
        view.hide_viewed = props["hide_viewed"].as_bool() == Some(true);
        if view.split || view.hide_viewed {
            view.rebuild(cx);
        }
        view
    }

    pub fn new(session: String, target: Target, source: Arc<dyn DiffSource>, window: &mut Window, cx: &mut Context<Self>) -> Self {
        Self::build(session, target, source, None, window, cx)
    }

    /// A share's Diff pane on `session`'s branch diff, as guests see it, with the threads of `share` beside it. `guest` is the source a
    /// guest's pane reads through.
    pub fn shared(
        session: String,
        source: Arc<dyn DiffSource>,
        share: crate::sharing::threads::Source,
        calls: Arc<dyn crate::sessions::calls::SessionCalls>,
        guest: Option<Arc<crate::sharing::diff::SharedDiffSource>>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let home = cx.focus_handle();
        let id = match &share {
            crate::sharing::threads::Source::Hosted(id) | crate::sharing::threads::Source::Joined(id) => id.clone(),
        };
        let threads = cx.new(|cx| crate::sharing::threads::Threads::new(share, calls, home.clone(), cx));
        let mut view = Self::build(session, Target::default(), source, Some(ShareMode { id, threads: threads.clone(), guest }), window, cx);
        view.focus = home;
        view._subscriptions.push(cx.observe(&threads, |_, _, cx| cx.notify()));
        view._subscriptions.push(cx.subscribe(&threads, |this, _, event: &crate::sharing::threads::ThreadsEvent, cx| match event {
            crate::sharing::threads::ThreadsEvent::ShowRow { path, row } => this.show_row(path, (row.side, row.line), cx),
        }));
        view
    }

    fn build(session: String, target: Target, source: Arc<dyn DiffSource>, share: Option<ShareMode>, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let files_per_read = source.window();
        let list = ListState::new(0, ListAlignment::Top, px(800.0));
        let weak = cx.entity().downgrade();
        list.set_scroll_handler(move |event, _, cx| {
            let visible = event.visible_range.clone();
            weak.update(cx, |this, cx| {
                this.cursor = None;
                this.leave_box();
                // The person scrolled away while a card's file was read: the stream must not jump back to the card's row.
                this.row_pending = None;
                this.read_visible(visible, cx);
            })
            .ok();
        });
        // The daemon state is one per process, and a test thread's change would wake this task on
        // another test's thread: tests call `refresh` themselves.
        let watch = if cfg!(test) { Task::ready(()) } else { Self::watch(cx) };
        let base_picker = cx.new(|cx| {
            let mut select = Select::new("diff-base", window, cx);
            select.set_compact(true);
            select.set_items(Base::ALL.into_iter().map(|b| SelectItem::new(b.name(), b.label()).detail(b.about())).collect(), cx);
            select
        });
        let ref_picker = cx.new(|cx| {
            let mut select = Select::new("diff-ref", window, cx);
            select.set_compact(true);
            select.searchable("Search", None, window, cx);
            select
        });
        let search = cx.new(|cx| InputState::new(window, cx).placeholder("Search"));
        let weak = cx.entity().downgrade();
        let subscriptions = vec![
            cx.subscribe(&search, |this, input, event: &InputEvent, cx| match event {
                InputEvent::Change => {
                    let query = input.read(cx).value().to_string();
                    this.set_query(query, cx);
                }
                InputEvent::PressEnter { shift, .. } => this.step_match(if *shift { -1 } else { 1 }, cx),
                _ => {}
            }),
            cx.subscribe(&base_picker, |this, _, event: &SelectEvent, cx| {
                let SelectEvent::Change(item) = event;
                if let Some(base) = Base::from_name(&item.value) {
                    this.pick_base(base, cx);
                }
            }),
            cx.subscribe(&ref_picker, |this, _, event: &SelectEvent, cx| {
                let SelectEvent::Change(item) = event;
                let value = (!item.value.is_empty()).then(|| item.value.to_string());
                let target = match this.target.base {
                    Base::Commit => Target { commit: value, ..this.target.clone() },
                    _ => Target { base: Base::Branch, against: value, commit: None, ..Target::default() },
                };
                this.set_target(target, cx);
            }),
            // Inputs take the arrows, Enter and Esc as actions, which run before a key listener (ui::Select).
            cx.intercept_keystrokes(move |event, window, cx| {
                let Some(this) = weak.upgrade() else { return };
                let (pickers, search, body) = {
                    let v = this.read(cx);
                    ([v.base_picker.clone(), v.ref_picker.clone()], v.search.clone(), v.focus.clone())
                };
                // Escape leaves the search: it clears the field and gives the keys back to the diff.
                if event.keystroke.key == "escape" && search.read(cx).focus_handle(cx).is_focused(window) {
                    search.update(cx, |s, cx| s.set_value("", window, cx));
                    this.update(cx, |v, cx| v.set_query(String::new(), cx));
                    body.focus(window, cx);
                    cx.stop_propagation();
                    return;
                }
                if this.update(cx, |v, cx| v.publish_key(&event.keystroke, window, cx)) {
                    cx.stop_propagation();
                    return;
                }
                if this.update(cx, |v, cx| v.text_key(&event.keystroke, window, cx)) {
                    cx.stop_propagation();
                    return;
                }
                if event.keystroke.key == "escape" && this.update(cx, |v, cx| v.escape_typing(window, cx)) {
                    cx.stop_propagation();
                    return;
                }
                if this.update(cx, |v, cx| v.menu_key(&event.keystroke, window, cx)) {
                    cx.stop_propagation();
                    return;
                }
                for picker in pickers {
                    if picker.read(cx).has_focus(window, cx) && picker.update(cx, |s, cx| s.handle_key(&event.keystroke, window, cx)) {
                        cx.stop_propagation();
                        return;
                    }
                }
            }),
        ];
        let mut view = DiffView {
            session,
            target,
            source,
            changes: None,
            commits: Vec::new(),
            commits_of_branch: false,
            had_files: false,
            error: None,
            read: 0,
            reading: Reading::default(),
            waiting: true,
            first_read: None,
            loaded: HashMap::new(),
            asked: HashSet::new(),
            spans: HashMap::new(),
            expanded: Expanded::new(),
            opening: HashSet::new(),
            items: Vec::new(),
            list,
            tree: true,
            rail: SideWidth::load(RAIL),
            overview_facts: SideWidth::load(OVERVIEW_FACTS),
            closed: HashSet::new(),
            folded: HashSet::new(),
            isolate: None,
            split: false,
            wrap_drawn: wrap_lines(),
            hscroll: px(0.0),
            longest_line: 0,
            viewed: ViewedMarks::new(),
            folded_for: HashSet::new(),
            hide_viewed: false,
            viewed_error: None,
            search,
            query: String::new(),
            matches: Vec::new(),
            marks: HashMap::new(),
            current: None,
            shown_match: None,
            cursor: None,
            seen: 0,
            reviews: None,
            reviews_seen: 0,
            review_read: 0,
            reviews_reading: Reading::default(),
            review_error: None,
            reviews_failed: false,
            unseen: false,
            cards: Vec::new(),
            markdown: HashMap::new(),
            drafts: Vec::new(),
            unplaced: Vec::new(),
            overview: false,
            overview_settled: false,
            overview_scroll: ScrollHandle::new(),
            overview_width: Rc::new(Cell::new(px(f32::MAX))),
            commits_folded: false,
            earlier_open: false,
            open_commits: HashSet::new(),
            open_resolved: HashSet::new(),
            thread_code: HashMap::new(),
            syntax_colors: crate::markdown::highlight::syntax_colors(),
            composer: None,
            box_reveal: None,
            overview_reveal: None,
            return_to: None,
            composer_drawn: Rc::default(),
            selection: None,
            text_selection: None,
            sending: false,
            last_sent: None,
            send_menu: false,
            menu_list: ui::MenuList::default(),
            file_menu: None,
            note: None,
            publish: None,
            publish_seq: 0,
            anchors: ui::Anchors::default(),
            walk: None,
            walk_pending: false,
            reveal_pending: None,
            row_pending: None,
            rebuilds: 0,
            thread_rows: HashMap::new(),
            thread_rows_of: None,
            nudge: None,
            base_picker,
            ref_picker,
            refs: Vec::new(),
            refs_failed: false,
            refs_reading: Reading::default(),
            window: files_per_read,
            share,
            visible: 0..0,
            focus: cx.focus_handle(),
            _watch: watch,
            _subscriptions: subscriptions,
        };
        view.sync_pickers(cx);
        view
    }

    /// Reads the diff, its reviews and the branches when the pane is first drawn, or when a command needs them before that.
    fn start(&mut self, cx: &mut Context<Self>) {
        if !std::mem::take(&mut self.waiting) {
            return;
        }
        let reads = !self.session.is_empty();
        self.first_read = Some(FirstRead { ended: async_channel::bounded(1), list: reads, files: 0, reviews: reads && self.share.is_none() });
        self.refresh(cx);
        match &self.share {
            Some(share) => share.threads.update(cx, |threads, cx| threads.open_diff(cx)),
            None => {
                self.read_reviews(cx);
                self.read_branches(cx);
            }
        }
        self.settle_first_read(|_| {});
    }

    /// Starts a pane that was never drawn. While its first read runs, answers a channel that closes when the read ends, also when it fails.
    pub fn first_read(&mut self, cx: &mut Context<Self>) -> Option<async_channel::Receiver<()>> {
        self.start(cx);
        self.first_read.as_ref().map(|first| first.ended.1.clone())
    }

    fn settle_first_read(&mut self, answered: impl FnOnce(&mut FirstRead)) {
        let Some(first) = &mut self.first_read else { return };
        answered(first);
        if !first.list && !first.reviews && first.files == 0 {
            self.first_read = None;
        }
    }

    #[cfg(test)]
    pub fn is_waiting(&self) -> bool {
        self.waiting
    }

    /// The threads beside a share's pane.
    #[cfg(test)]
    pub fn share_threads(&self) -> Option<Entity<crate::sharing::threads::Threads>> {
        self.share.as_ref().map(|share| share.threads.clone())
    }

    /// Why a share's pane shows no diff now: guests no longer see it. The pane stays, so a person sees it went.
    fn share_off(&self) -> Option<&'static str> {
        let share = self.share.as_ref()?;
        let on = match share.guest {
            Some(_) => crate::daemon::with_joined(|joined| joined.get(&share.id).is_some_and(|view| view.has_part("diff"))),
            None => crate::daemon::with_shares(|shares| shares.get(&share.id).is_some_and(|hosted| hosted.diff == Some(true))),
        };
        (!on).then_some(if share.guest.is_some() { "The host no longer shares the diff" } else { "Guests no longer see the diff" })
    }

    fn is_guest(&self) -> bool {
        self.share.as_ref().is_some_and(|share| share.guest.is_some())
    }

    /// Brings the row `coord` of the file at `path` into view, the file read and opened first.
    fn show_row(&mut self, path: &str, coord: (Side, u32), cx: &mut Context<Self>) {
        let Some(file) = self.files().iter().position(|f| f.path == path) else { return };
        if self.folded.remove(path) {
            self.rebuild(cx);
        }
        self.reveal(file, cx);
        self.row_pending = Some((path.to_owned(), coord));
        self.scroll_to_pending_row(cx);
    }

    /// Scrolls to the row a card asked for once its file is read. A file read without the row (it changed since) ends the wait.
    fn scroll_to_pending_row(&mut self, cx: &mut Context<Self>) {
        let Some((path, coord)) = self.row_pending.clone() else { return };
        let Some(file) = self.files().iter().position(|f| f.path == path) else {
            self.row_pending = None;
            return;
        };
        if let Some(ix) = self.row_item(file, coord) {
            self.row_pending = None;
            self.list.scroll_to(ListOffset { item_ix: ix.saturating_sub(2), offset_in_item: px(0.0) });
            cx.notify();
        } else if self.loaded.get(&path).is_some_and(|read| read.state != "loading") {
            self.row_pending = None;
        }
    }

    /// Where in the stream row `coord` of file `file` is drawn.
    fn row_item(&self, file: usize, coord: (Side, u32)) -> Option<usize> {
        let path = self.path_of(file)?;
        let rows = |h: usize| self.loaded.get(path).and_then(|d| d.hunks.get(h)).map(|h| &h.rows);
        let on = |h: usize, r: usize| rows(h).and_then(|rows| rows.get(r)).is_some_and(|row| stream::on_line(row, coord.0, coord.1));
        self.items.iter().position(|item| match *item {
            Item::Row(f, h, r) => f == file && on(h, r),
            Item::Pair(f, h, old, new) => f == file && [old, new].into_iter().flatten().any(|r| on(h, r)),
            _ => false,
        })
    }

    /// Which of the share's threads cover row `r` of hunk `h` of the file at `path`: None, or whether one of them is the active one.
    fn thread_tint(&self, path: &str, h: usize, r: usize) -> Option<bool> {
        self.thread_rows.get(&(path.to_owned(), h))?.iter().filter(|(from, to, _)| (*from..=*to).contains(&r)).map(|(_, _, active)| *active).reduce(|a, b| a || b)
    }

    /// Works out `thread_rows` again when the share's marks or the stream changed since: each mark walks its file's hunks once.
    fn sync_thread_rows(&mut self, cx: &App) {
        let Some(share) = &self.share else { return };
        let marks = share.threads.read(cx).diff_marks();
        if self.thread_rows_of.as_ref().is_some_and(|(of, at)| *of == marks && *at == self.rebuilds) {
            return;
        }
        let mut rows: HashMap<(String, usize), Vec<(usize, usize, bool)>> = HashMap::new();
        for mark in &marks {
            let Some(read) = self.loaded.get(&mark.path) else { continue };
            for (h, hunk) in read.hunks.iter().enumerate() {
                let (mut from, mut to) = (None, None);
                for (r, row) in hunk.rows.iter().enumerate() {
                    from = from.or_else(|| stream::on_line(row, mark.start.side, mark.start.line).then_some(r));
                    to = to.or_else(|| stream::on_line(row, mark.end.side, mark.end.line).then_some(r));
                }
                if let (Some(from), Some(to)) = (from, to) {
                    rows.entry((mark.path.clone(), h)).or_default().push((from.min(to), from.max(to), mark.active));
                    break;
                }
            }
        }
        self.thread_rows = rows;
        self.thread_rows_of = Some((marks, self.rebuilds));
    }

    fn read_branches(&mut self, cx: &mut Context<Self>) {
        if self.session.is_empty() {
            return;
        }
        self.refs_reading.start();
        let (source, session) = (self.source.clone(), self.session.clone());
        let task = crate::daemon::spawn_calls(cx.background_executor(), move || source.branches(&session));
        cx.spawn(async move |this, cx| {
            // No refs only leaves the default branch to pick; the diff itself says what failed.
            let refs = task.await;
            this.update(cx, |this, cx| {
                let news = this.refs_reading.end();
                this.refs_failed = refs.is_err();
                this.refs = refs.unwrap_or_default();
                this.sync_pickers(cx);
                if news && this.refs_failed {
                    this.read_branches(cx);
                }
            })
            .ok();
        })
        .detach();
    }

    /// Puts the target into the two pickers: the base, and the ref or commit it needs.
    fn sync_pickers(&mut self, cx: &mut Context<Self>) {
        let base = self.target.base;
        self.base_picker.update(cx, |s, cx| s.set_selected(Some(SelectItem::new(base.name(), base.label())), cx));
        let changes = self.changes.as_ref();
        let (items, selected, placeholder, disabled): (Vec<SelectItem>, Option<SelectItem>, String, Option<SharedString>) = match base {
            Base::Branch => {
                let default = changes.map(|c| c.default_branch.clone()).filter(|b| !b.is_empty());
                let default_item = SelectItem::new("", "Default branch").detail(default.unwrap_or_else(|| "origin's default".into()));
                let items = std::iter::once(default_item.clone()).chain(self.refs.iter().map(|r| SelectItem::new(r.clone(), short_ref(r)).detail(r.clone()))).collect();
                let selected = match &self.target.against {
                    Some(r) => SelectItem::new(r.clone(), short_ref(r)),
                    None => default_item,
                };
                (items, Some(selected), String::new(), None)
            }
            Base::Commit => {
                let commits = self.commits.as_slice();
                let item = |c: &data::CommitInfo| SelectItem::new(c.id.clone(), c.subject.clone()).detail(format!("{} \u{b7} {}", short_id(&c.id), c.author));
                let items = commits.iter().map(item).collect();
                let selected = self.target.commit.as_ref().map(|id| commits.iter().find(|c| &c.id == id).map(item).unwrap_or_else(|| SelectItem::new(id.clone(), short_id(id))));
                (items, selected, "HEAD".into(), None)
            }
            Base::Turn => (Vec::new(), None, "The turn's snapshots".into(), Some("A turn compares the work tree as the turn ended with how it began".into())),
            _ => (Vec::new(), None, "Nothing to pick".into(), Some("Only Branch and A commit compare with something you pick".into())),
        };
        self.ref_picker.update(cx, |s, cx| {
            s.set_items(items, cx);
            s.set_selected(selected, cx);
            s.set_placeholder(placeholder, cx);
            s.set_disabled(disabled, cx);
        });
    }

    fn pick_base(&mut self, base: Base, cx: &mut Context<Self>) {
        if base == self.target.base {
            return;
        }
        if base == Base::Commit && !self.commits.is_empty() {
            self.step_commit(1, cx);
            return;
        }
        self.set_target(Target { base, against: self.kept_against(base), ..Target::default() }, cx);
    }

    /// The branch picked to compare with, for the bases it means something to. A commit comparison keeps it: it decides which commits are
    /// the branch's own, and the way back to the branch needs it.
    fn kept_against(&self, base: Base) -> Option<String> {
        self.target.against.clone().filter(|_| matches!(base, Base::Branch | Base::Commit))
    }

    /// Reads another comparison and tells the window to keep it with the pane.
    pub fn set_target(&mut self, target: Target, cx: &mut Context<Self>) {
        if target == self.target {
            return;
        }
        self.target = target.clone();
        self.leave_box();
        // Rows of another comparison are not this one's.
        self.loaded.clear();
        self.spans.clear();
        self.expanded.clear();
        self.had_files = self.changes.as_ref().map_or(self.had_files, |c| !c.files.is_empty());
        self.changes = None;
        self.rebuild(cx);
        self.sync_pickers(cx);
        cx.emit(DiffEvent::Keep("target", json!(target)));
        if let Some(first) = &mut self.first_read {
            first.list = true;
        }
        if self.waiting { self.start(cx) } else { self.refresh(cx) }
    }

    /// Reads again when the daemon reports this session's checkout changed, or after a read failed.
    fn watch(cx: &mut Context<Self>) -> Task<()> {
        crate::daemon::watch_view(cx, |this, cx| this.on_daemon_news(cx))
    }

    /// A pane restored with the window reads before the daemon is up: a failed read tries again on its next news, which
    /// the daemon's answer to the app's connect is.
    fn on_daemon_news(&mut self, cx: &mut Context<Self>) {
        if self.waiting {
            return;
        }
        if !self.reading.holds_news() && (self.source.news(&self.session) != self.seen || self.error.is_some()) {
            self.refresh(cx);
        }
        if self.share.is_some() {
            return;
        }
        if !self.reviews_reading.holds_news() && (crate::daemon::review_changes(&self.session) != self.reviews_seen || self.reviews_failed) {
            self.on_review_changed(cx);
        }
        if !self.refs_reading.holds_news() && self.refs_failed {
            self.read_branches(cx);
        }
    }

    fn files(&self) -> &[ChangedFile] {
        self.changes.as_ref().map_or(&[], |c| c.files.as_slice())
    }

    /// Reads the change list again, then the rows of the files it had read and of the first window.
    pub fn refresh(&mut self, cx: &mut Context<Self>) {
        if self.session.is_empty() {
            self.error = Some("This pane names no session.".into());
            return;
        }
        self.seen = self.source.news(&self.session);
        self.read += 1;
        self.reading.start();
        let read = self.read;
        let (source, session, target) = (self.source.clone(), self.session.clone(), self.target.clone());
        let task = crate::daemon::spawn_calls(cx.background_executor(), move || source.changes(&session, &target));
        cx.spawn(async move |this, cx| {
            let result = task.await;
            this.update(cx, |this, cx| {
                let (current, failed) = (read == this.read, result.is_err());
                this.changes_read(read, result, cx);
                let again = failed && read != this.read;
                this.settle_first_read(|first| first.list &= !current || again);
            })
            .ok();
        })
        .detach();
        self.read_viewed(cx);
    }

    /// A daemon without `review.state` (an older machine) leaves the pane with no marks: the diff reads on.
    fn read_viewed(&mut self, cx: &mut Context<Self>) {
        let (source, session) = (self.source.clone(), self.session.clone());
        let task = crate::daemon::spawn_calls(cx.background_executor(), move || source.viewed(&session));
        cx.spawn(async move |this, cx| {
            let Ok(marks) = task.await else { return };
            this.update(cx, |this, cx| {
                this.viewed = marks;
                this.rebuild(cx);
            })
            .ok();
        })
        .detach();
    }

    /// Whether the file's diff as read is the one the person viewed. A file not read yet has no version to match.
    fn is_viewed(&self, path: &str) -> bool {
        self.loaded.get(path).is_some_and(|d| self.viewed.get(path) == Some(&d.version))
    }

    fn viewed_paths(&self) -> HashSet<String> {
        self.files().iter().filter(|f| self.is_viewed(&f.path)).map(|f| f.path.clone()).collect()
    }

    /// The paths the stream and the rail leave out.
    fn hidden(&self) -> HashSet<String> {
        if self.hide_viewed { self.viewed_paths() } else { HashSet::new() }
    }

    /// Marks a file viewed (and folds it, then goes on to the next file not viewed) or clears its mark.
    /// The mark shows at once; if the daemon refuses it, it goes back and the toolbar says why.
    pub fn toggle_viewed(&mut self, file: usize, cx: &mut Context<Self>) -> Result<(), String> {
        let path = self.path_of(file).map(str::to_owned).ok_or("no such file")?;
        let version = self.loaded.get(&path).filter(|d| !d.version.is_empty()).map(|d| d.version.clone()).ok_or_else(|| format!("{path} is not read yet"))?;
        let on = !self.is_viewed(&path);
        let before = self.viewed.clone();
        let next = on.then(|| self.next_unviewed(file)).flatten();
        if on {
            self.viewed.insert(path.clone(), version.clone());
            self.folded.insert(path.clone());
            self.folded_for.insert((path.clone(), version.clone()));
        } else {
            self.viewed.remove(&path);
            self.folded.remove(&path);
        }
        self.viewed_error = None;
        self.rebuild(cx);
        if let Some(next) = next {
            self.reveal(next, cx);
        }
        let (source, session) = (self.source.clone(), self.session.clone());
        let task = crate::daemon::spawn_calls(cx.background_executor(), move || source.set_viewed(&session, &path, &version, on));
        cx.spawn(async move |this, cx| {
            let result = task.await;
            this.update(cx, |this, cx| {
                match result {
                    Ok(marks) => this.viewed = marks,
                    Err(e) => {
                        this.viewed = before;
                        this.viewed_error = Some(e);
                    }
                }
                this.rebuild(cx);
            })
            .ok();
        })
        .detach();
        Ok(())
    }

    /// The first file after `file` in the stream's order that is not viewed.
    fn next_unviewed(&self, file: usize) -> Option<usize> {
        let order = stream::file_order(self.files(), self.tree, &HashSet::new());
        let at = order.iter().position(|&f| f == file)?;
        order[at + 1..].iter().copied().find(|&f| self.path_of(f).is_some_and(|p| !self.is_viewed(p)))
    }

    fn toggle_hide_viewed(&mut self, cx: &mut Context<Self>) {
        self.hide_viewed = !self.hide_viewed;
        self.rebuild(cx);
        cx.emit(DiffEvent::Keep("hide_viewed", json!(self.hide_viewed)));
    }

    fn changes_read(&mut self, read: u64, result: Result<Changes, String>, cx: &mut Context<Self>) {
        if read != self.read {
            return;
        }
        // The checkout changed while this read ran, so its answer may be old already, or the daemon came up after it failed.
        if self.reading.end() && (self.source.news(&self.session) != self.seen || result.is_err()) {
            self.refresh(cx);
        }
        let changes = match result {
            Ok(changes) => changes,
            Err(e) => {
                self.error = Some(e);
                cx.notify();
                return;
            }
        };
        self.error = None;
        let paths: HashSet<&str> = changes.files.iter().map(|f| f.path.as_str()).collect();
        // Rows read before stay until their file is read again, so a refresh does not flash.
        self.loaded.retain(|path, _| paths.contains(path.as_str()));
        self.spans.retain(|path, _| paths.contains(path.as_str()));
        if self.isolate.as_ref().is_some_and(|p| !paths.contains(p.as_str())) {
            self.isolate = None;
        }
        let window = self.window;
        // A guest's daemon holds only a few files: reading again every file read before would push out those on screen.
        let mut windows: Vec<usize> = if self.is_guest() {
            // At most what the daemon holds at once: more would push out what this read just asked for, and each push is news again.
            stream::windows_of(&self.items, self.visible.clone(), window).into_iter().take(crate::sharing::diff::GUEST_FILES / window.max(1)).collect()
        } else {
            changes.files.iter().enumerate().filter(|(_, f)| self.loaded.contains_key(&f.path)).map(|(i, _)| i / window).collect()
        };
        // The file the stream starts with, which the rail's order may take from any window.
        windows.extend(stream::file_order(&changes.files, self.tree, &HashSet::new()).first().map(|f| f / window));
        windows.sort_unstable();
        windows.dedup();
        self.commits = changes.commits.iter().rev().cloned().collect();
        self.commits_of_branch = changes.branch_available;
        if let Some((share, guest)) = self.share.as_ref().and_then(|share| Some((share.threads.clone(), share.guest.clone()?))) {
            share.update(cx, |threads, cx| threads.set_diff_files(guest.paths(), cx));
        }
        let anchor = self.reading_place();
        self.changes = Some(changes);
        self.asked.clear();
        // The list may have changed under the index.
        self.cursor = None;
        self.sync_pickers(cx);
        self.rebuild_at(anchor, cx);
        for window in windows {
            self.read_window(window, cx);
        }
        if !self.reading.running {
            self.reveal_pending_path(cx);
        }
    }

    /// Shows the file `path` of the list, now or when the list arrives.
    pub fn reveal_path(&mut self, path: String, cx: &mut Context<Self>) {
        self.reveal_pending = Some(path);
        if self.changes.is_some() {
            self.reveal_pending_path(cx);
        }
    }

    fn reveal_pending_path(&mut self, cx: &mut Context<Self>) {
        let Some(path) = self.reveal_pending.take() else { return };
        if let Some(file) = self.files().iter().position(|f| f.path == path) {
            self.reveal(file, cx);
        }
    }

    fn read_visible(&mut self, visible: std::ops::Range<usize>, cx: &mut Context<Self>) {
        self.visible = visible.clone();
        let most = if self.is_guest() { crate::sharing::diff::GUEST_FILES / self.window.max(1) } else { usize::MAX };
        for window in stream::windows_of(&self.items, visible, self.window).into_iter().take(most) {
            self.read_window(window, cx);
        }
    }

    fn read_window(&mut self, window: usize, cx: &mut Context<Self>) {
        let paths: Vec<String> = self.files().iter().skip(window * self.window).take(self.window).map(|f| f.path.clone()).collect();
        if paths.is_empty() || !self.asked.insert(window) {
            return;
        }
        let first = self.first_read.as_mut().filter(|first| first.list).map(|first| first.files += 1).is_some();
        let read = self.read;
        let (source, session, target) = (self.source.clone(), self.session.clone(), self.target.clone());
        let task = crate::daemon::spawn_calls(cx.background_executor(), move || {
            let result = source.files(&session, &target, &paths);
            (paths, result)
        });
        cx.spawn(async move |this, cx| {
            let (paths, result) = task.await;
            this.update(cx, |this, cx| {
                this.files_read(read, paths, result, cx);
                if first {
                    this.settle_first_read(|first| first.files -= 1);
                }
            })
            .ok();
        })
        .detach();
    }

    fn files_read(&mut self, read: u64, paths: Vec<String>, result: Result<Vec<FileDiff>, String>, cx: &mut Context<Self>) {
        if read != self.read {
            return;
        }
        match result {
            Ok(files) => {
                for file in files {
                    // Lines opened in an older diff of the file may no longer sit between its hunks.
                    if self.loaded.get(&file.path).is_some_and(|old| old.version != file.version) {
                        self.expanded.retain(|(path, _), _| *path != file.path);
                    }
                    self.loaded.insert(file.path.clone(), file);
                }
            }
            // One window failing shows on its files; the others read on.
            Err(e) => self.loaded.extend(paths.into_iter().map(|path| (path.clone(), FileDiff { path, state: "error".into(), error: Some(e.clone()), ..FileDiff::default() }))),
        }
        self.highlight(cx);
        self.rebuild(cx);
    }

    fn recolor_on_theme_change(&mut self, cx: &mut Context<Self>) {
        let colors = crate::markdown::highlight::syntax_colors();
        if colors == self.syntax_colors {
            return;
        }
        self.syntax_colors = colors;
        self.spans.clear();
        self.highlight(cx);
        let styles = ktrlr_shell::SyntaxStyles(self.syntax_colors.clone());
        for ((path, _), opened) in &mut self.expanded {
            opened.spans = stream::highlight_rows(path, &opened.rows, &styles);
        }
        self.thread_code = self.read_thread_code();
    }

    /// Colors the files whose version has none yet, off the UI thread.
    fn highlight(&mut self, cx: &mut Context<Self>) {
        let todo: Vec<FileDiff> = self.loaded.values().filter(|f| f.state == "text" && self.spans.get(&f.path).is_none_or(|(v, _)| *v != f.version)).cloned().collect();
        if todo.is_empty() {
            return;
        }
        for file in &todo {
            self.spans.insert(file.path.clone(), (file.version.clone(), None));
        }
        let styles = ktrlr_shell::SyntaxStyles(crate::markdown::highlight::syntax_colors());
        let task = cx.background_executor().spawn(async move {
            todo.into_iter()
                .map(|f| {
                    let spans = stream::highlight(&f, &styles);
                    (f.path, f.version, spans)
                })
                .collect::<Vec<_>>()
        });
        cx.spawn(async move |this, cx| {
            let done = task.await;
            this.update(cx, |this, cx| {
                for (path, version, spans) in done {
                    // A newer version asked meanwhile keeps its own place.
                    if let Some(slot) = this.spans.get_mut(&path).filter(|(v, _)| *v == version) {
                        slot.1 = spans.map(Arc::new);
                    }
                }
                cx.notify();
            })
            .ok();
        })
        .detach();
    }

    /// Makes the stream again and keeps the item at the top where it was: the same item when
    /// it is still there, else its file's header.
    fn rebuild(&mut self, cx: &mut Context<Self>) {
        self.rebuild_at(self.reading_place(), cx);
    }

    /// `rebuild` with the place to keep, for a caller that has replaced the change list the stream's items count in.
    fn rebuild_at(&mut self, anchor: Option<Place>, cx: &mut Context<Self>) {
        let empty = HashMap::new();
        // A file viewed at its current version folds once, when the stream first sees it so (a mark read from the daemon).
        let newly: Vec<(String, String)> =
            self.files().iter().filter(|f| self.is_viewed(&f.path)).filter_map(|f| Some((f.path.clone(), self.viewed.get(&f.path)?.clone()))).filter(|key| !self.folded_for.contains(key)).collect();
        for (path, version) in newly {
            self.folded.insert(path.clone());
            self.folded_for.insert((path, version));
        }
        let order = stream::file_order(self.files(), self.tree, &self.hidden());
        let (cards, placed) = self.arrange_cards(&order);
        self.cards = cards;
        self.drafts = self.reviews.as_ref().and_then(|r| r.draft.as_ref()).map(|d| d.comments.clone()).unwrap_or_default();
        let (draft_places, unplaced) = self.arrange_drafts(&order);
        self.unplaced = unplaced;
        self.sync_markdown();
        self.thread_code = self.read_thread_code();
        let mut extras = Extras { cards: placed, drafts: draft_places, composer: self.composer_place() };
        let changes = self.changes.as_ref();
        let files = changes.map_or(&[][..], |c| c.files.as_slice());
        let stream_of =
            |extras: &Extras| stream::items_with(files, &order, if changes.is_some() { &self.loaded } else { &empty }, &self.expanded, &self.folded, self.isolate.as_deref(), self.split, extras);
        let mut items = stream_of(&extras);
        // The rows the box was opened on can leave the diff while the person types: the box goes to the file's header, as an outdated comment does.
        if let Some((file, At::Line(..))) = extras.composer
            && !items.contains(&Item::Composer(file))
        {
            extras.composer = Some((file, At::Header));
            items = stream_of(&extras);
        }
        if self.is_guest() {
            items.retain(|item| !matches!(item, Item::Expand(..)));
        }
        let place = anchor.and_then(|place| place.find(&items, files));
        self.items = items;
        if let Some(sel) = self.text_selection.as_mut()
            && !sel.follow(&self.items)
        {
            self.text_selection = None;
        }
        self.longest_line = self.widest_row();
        self.list.reset(self.items.len());
        // The reset dropped the heights a reveal measures the box by.
        if let Some(reveal) = self.box_reveal.as_mut() {
            reveal.laid_out = false;
        }
        if let Some(place) = place {
            self.list.scroll_to(place);
        }
        if self.menu_file().is_none() {
            self.file_menu = None;
        }
        self.find_matches();
        self.keep_walk();
        if self.walk_pending {
            self.scroll_to_walk();
        }
        self.rebuilds += 1;
        self.scroll_to_pending_row(cx);
        cx.notify();
    }

    /// Whether the comparison on screen is the branch's, the one agents review.
    fn shows_branch(&self) -> bool {
        self.changes.as_ref().is_some_and(|c| c.resolved.base == Base::Branch)
    }

    /// The open agent comments of files in the diff in walk order (the rail's file order, a file's own comment before its rows, then by line), and where each is drawn. A comment is drawn once its file is read: under the row it ends on, or under the file's header when it is for the file or its rows left the diff.
    fn arrange_cards(&self, order: &[usize]) -> (Vec<CardInfo>, Vec<Placed>) {
        let (Some(state), true) = (&self.reviews, self.shows_branch()) else { return (Vec::new(), Vec::new()) };
        let files = self.files();
        let rank = |file: usize| order.iter().position(|&o| o == file).unwrap_or(order.len());
        let mut found: Vec<(usize, &data::Review, &Comment)> = state
            .open
            .iter()
            .flat_map(|review| review.open_comments().map(move |comment| (review, comment)))
            .filter(|(_, comment)| comment.kind != CommentKind::Review)
            .filter_map(|(review, comment)| Some((files.iter().position(|f| Some(&f.path) == comment.path.as_ref())?, review, comment)))
            .filter(|(file, ..)| order.contains(file))
            .collect();
        found.sort_by_key(|(file, _, c)| (rank(*file), c.kind != CommentKind::File, c.start_line, c.end_line));
        let mut cards = Vec::new();
        let mut placed = Vec::new();
        for (file, review, comment) in found {
            let spot = self.place(file, comment);
            if let Some((at, _)) = spot {
                placed.push(Placed { file, at, card: cards.len() });
            }
            let author = if review.author.is_empty() { review.agent.clone() } else { review.author.clone() };
            cards.push(CardInfo { comment: comment.clone(), author, agent: review.agent.clone(), outdated: spot.is_some_and(|(_, outdated)| outdated) });
        }
        (cards, placed)
    }

    /// Where a comment of `file` is drawn, and whether its rows read differently now. None while the file's rows are not read.
    fn place(&self, file: usize, comment: &Comment) -> Option<(At, bool)> {
        let path = &self.files().get(file)?.path;
        let rows: Option<Vec<&Row>> = self.loaded.get(path).filter(|d| d.state == "text").map(|d| d.hunks.iter().flat_map(|h| h.rows.iter()).collect());
        match (comment.kind, &rows) {
            (CommentKind::File, _) => Some((At::Header, false)),
            (_, None) => None,
            (_, Some(rows)) => {
                let (side, line) = comment.end();
                let fresh = data::span_quote(rows, comment.start(), comment.end()).is_some_and(|quote| quote == comment.quote);
                let anchored = rows.iter().any(|row| match side {
                    Side::Additions => row.new_line == line,
                    Side::Deletions => row.old_line == line,
                });
                Some((if anchored { At::Line(side, line) } else { At::Header }, !fresh))
            }
        }
    }

    /// The comparison a new comment's lines count in: what the daemon read, else what the pane asked for.
    fn current_target(&self) -> Target {
        self.changes.as_ref().map_or_else(|| self.target.clone(), |c| c.resolved.clone())
    }

    /// Where each draft comment is drawn in the stream, and which ones the Overview lists instead. A reply sits under its agent comment's card. Another comparison's comments are listed, since their lines are not these rows.
    fn arrange_drafts(&self, order: &[usize]) -> (Vec<Placed>, Vec<usize>) {
        let files = self.files();
        let here = self.current_target();
        let mut placed = Vec::new();
        let mut unplaced = Vec::new();
        for (ix, comment) in self.drafts.iter().enumerate() {
            if let Some(parent) = &comment.parent {
                if !self.cards.iter().any(|c| &c.comment.id == parent) {
                    unplaced.push(ix);
                }
                continue;
            }
            let file = (comment.kind != CommentKind::Review && comment.target.as_ref() == Some(&here))
                .then(|| files.iter().position(|f| Some(&f.path) == comment.path.as_ref()))
                .flatten()
                .filter(|f| order.contains(f));
            match file {
                None => unplaced.push(ix),
                Some(file) => match self.place(file, comment) {
                    Some((at, _)) => placed.push(Placed { file, at, card: ix }),
                    // Its file is still being read: it is drawn when it is.
                    None if !self.loaded.contains_key(&files[file].path) => {}
                    None => unplaced.push(ix),
                },
            }
        }
        (placed, unplaced)
    }

    /// Where the open comment box of a new lines or file comment is drawn.
    fn composer_place(&self) -> Option<(usize, At)> {
        let files = self.files();
        match &self.composer.as_ref()?.purpose {
            Purpose::Lines { path, side, end, .. } => Some((files.iter().position(|f| &f.path == path)?, At::Line(*side, *end))),
            Purpose::File { path, .. } => Some((files.iter().position(|f| &f.path == path)?, At::Header)),
            _ => None,
        }
    }

    /// Whether nothing in the body draws the open comment box, since what it is about left the diff or the reviews, or folded, while the person typed.
    fn composer_adrift(&self) -> bool {
        let Some(composer) = &self.composer else { return false };
        if self.changes.as_ref().is_none_or(|c| c.unavailable.is_some() || c.files.is_empty()) {
            return true;
        }
        match &composer.purpose {
            Purpose::Lines { .. } | Purpose::File { .. } if self.overview => true,
            Purpose::Reply { .. } if self.overview => self.composer_outdated(),
            // The Overview draws a draft's box on the card of an unplaced draft and in a thread that is unfolded.
            Purpose::Edit { id } if self.overview => self.drafts.iter().position(|c| &c.id == id).is_none_or(|ix| match &self.drafts[ix].parent {
                Some(parent) => {
                    let mut threads = self.reviews.iter().flat_map(|r| &r.open).flat_map(|r| &r.comments);
                    !threads.any(|c| &c.id == parent && (c.status == data::CommentStatus::Open || c.status == data::CommentStatus::Dismissed && self.open_resolved.contains(parent)))
                }
                None => !self.unplaced.contains(&ix),
            }),
            // A file that was marked viewed elsewhere folds or hides, and its cards and boxes with it.
            _ => self.composer_item().is_none(),
        }
    }

    /// The stream's item that draws the open comment box: the box itself, or the card it is in.
    fn composer_item(&self) -> Option<usize> {
        let card_of = |id: &String| {
            let card = self.cards.iter().position(|c| &c.comment.id == id)?;
            self.items.iter().position(|item| matches!(item, Item::Card(_, at) if *at == card))
        };
        match &self.composer.as_ref()?.purpose {
            Purpose::Lines { .. } | Purpose::File { .. } => self.items.iter().position(|item| matches!(item, Item::Composer(_))),
            Purpose::Reply { parent } => card_of(parent),
            Purpose::Edit { id } => {
                let draft = self.drafts.iter().position(|c| &c.id == id)?;
                match &self.drafts[draft].parent {
                    Some(parent) => card_of(parent),
                    None => self.items.iter().position(|item| matches!(item, Item::Draft(_, at) if *at == draft)),
                }
            }
        }
    }

    fn reading_place(&self) -> Option<Place> {
        let top = self.list.logical_scroll_top();
        let item = self.items.get(top.item_ix)?;
        Some(Place { path: self.path_of(item.file())?.to_owned(), item: item.clone(), offset: top.offset_in_item })
    }

    fn show_box(&mut self, cx: &mut Context<Self>) {
        self.box_reveal = Some(BoxReveal::START);
        self.show_box_on_overview(cx);
    }

    fn show_box_on_overview(&mut self, cx: &mut Context<Self>) {
        self.overview_reveal = Some(BoxReveal::START);
        cx.notify();
    }

    /// The person moved the stream: the comment box does not pull it back, not to itself nor to where it was opened from.
    fn leave_box(&mut self) {
        (self.box_reveal, self.overview_reveal) = (None, None);
        self.return_to = None;
    }

    /// Moves the stream as little as it takes to show the whole comment box between the sticky header and the bottom edge.
    fn settle_box(&mut self, cx: &mut Context<Self>) {
        // Under the Overview the stream is not laid out: the box comes into view when the diff is back.
        let Some(mut reveal) = self.box_reveal.filter(|_| !self.overview) else { return };
        let Some(ix) = self.composer_item() else {
            self.box_reveal = None;
            return;
        };
        if self.nudge.is_some() {
            reveal.laid_out = false;
        } else if !reveal.laid_out {
            if ix < self.list.logical_scroll_top().item_ix {
                self.put_at_top(self.lead_in(ix));
            }
            self.composer_drawn.set(None);
            reveal.laid_out = true;
        } else {
            let viewport = self.list.viewport_bounds();
            let (from, to) = (viewport.top() + z(HEADER), viewport.bottom() - if self.walk.is_some() { z(WALK_BAR_ROOM) } else { px(0.0) });
            // A card can be taller than the pane, so there the box in it counts.
            let drawn = if matches!(self.items[ix], Item::Composer(_)) { self.list.bounds_for_item(ix) } else { self.composer_drawn.get() };
            let off = drawn.map(|b| out_of_view(b, from, to));
            if reveal.steps_left == 0 || off.is_some_and(|off| off.abs() < px(1.0)) {
                self.box_reveal = None;
                return;
            }
            match off {
                Some(off) => self.list.scroll_by(off),
                None => self.put_at_top(self.lead_in(ix)),
            }
            reveal = BoxReveal { laid_out: false, steps_left: reveal.steps_left - 1 };
        }
        self.box_reveal = Some(reveal);
        Self::draw_again(cx);
    }

    /// As `settle_box`, for the box in a thread or on a draft's card of the Overview. A box that stands above the page is in view.
    fn settle_overview_box(&mut self, cx: &mut Context<Self>) {
        let Some(reveal) = self.overview_reveal.filter(|_| self.overview && self.composer.is_some() && !self.composer_adrift()) else { return };
        let mut next = BoxReveal { laid_out: true, ..reveal };
        if reveal.laid_out {
            let page = self.overview_scroll.bounds();
            let off = self.composer_drawn.get().map(|b| out_of_view(b, page.top(), page.bottom()));
            if reveal.steps_left == 0 || off.is_some_and(|off| off.abs() < px(1.0)) {
                self.overview_reveal = None;
                return;
            }
            let at = self.overview_scroll.offset();
            self.overview_scroll.set_offset(point(at.x, at.y - off.unwrap_or_default()));
            next.steps_left -= 1;
        }
        self.composer_drawn.set(None);
        self.overview_reveal = Some(next);
        Self::draw_again(cx);
    }

    /// Asks for one more frame after the one being drawn. A `notify` during a draw is dropped, so it goes out after it.
    fn draw_again(cx: &mut Context<Self>) {
        let view = cx.entity().downgrade();
        cx.defer(move |cx| _ = view.update(cx, |_, cx| cx.notify()));
    }

    /// Where a view of item `ix` starts: up to three items before it, the rows it is about, but not above its file's header.
    fn lead_in(&self, ix: usize) -> usize {
        let header = Item::Header(self.items[ix].file());
        self.items[..ix].iter().rposition(|i| *i == header).map_or(ix, |h| h.max(ix.saturating_sub(3)))
    }

    /// Whether what the open comment box points at is no longer in the diff or the reviews.
    fn composer_outdated(&self) -> bool {
        match self.composer.as_ref().map(|c| &c.purpose) {
            Some(Purpose::Lines { path, .. } | Purpose::File { path, .. }) if !self.files().iter().any(|f| &f.path == path) => true,
            Some(Purpose::Lines { path, side, end, .. }) => self.loaded.get(path).is_some_and(|d| {
                !d.hunks.iter().flat_map(|h| &h.rows).any(|row| match side {
                    Side::Additions => row.new_line == *end,
                    Side::Deletions => row.old_line == *end,
                })
            }),
            Some(Purpose::File { .. }) | None => false,
            Some(Purpose::Reply { parent }) => !self.reviews.iter().flat_map(|r| &r.open).any(|r| r.open_comments().any(|c| &c.id == parent)),
            Some(Purpose::Edit { id }) => !self.drafts.iter().any(|c| &c.id == id),
        }
    }

    /// Keeps the text of each review summary and comment on screen and drops the ones that left.
    fn sync_markdown(&mut self) {
        let mut wanted: Vec<(String, String)> = Vec::new();
        for review in self.reviews.iter().flat_map(|r| &r.open) {
            wanted.push((format!("rv:{}", review.id), review.summary.clone()));
        }
        wanted.extend(self.reviews.iter().filter_map(|r| r.description.as_ref()).map(|d| (overview::description_key(d), d.text.clone())));
        // Resolved threads stay on the Overview, folded, so their text is kept too.
        wanted.extend(self.reviews.iter().flat_map(|r| &r.open).flat_map(|r| &r.comments).filter(|c| c.parent.is_none()).map(|c| (c.id.clone(), c.text.clone())));
        wanted.extend(self.drafts.iter().map(|draft| (draft_key(draft), draft.text.clone())));
        wanted.extend(self.described_commits().into_iter().filter(|c| !c.body.is_empty()).map(|c| (commit_key(c), c.body.clone())));
        wanted.extend(self.reviews.iter().flat_map(|r| &r.replies).map(|reply| (format!("rp:{}", reply.comment.id), reply.comment.text.clone())));
        wanted.extend(self.reviews.iter().flat_map(|r| &r.earlier).flat_map(|r| &r.comments).map(|c| (earlier_key(c), c.text.clone())));
        self.markdown = wanted.into_iter().collect();
    }

    /// The texts search looks in, by item and side. A row on both sides of a split row is one text.
    fn texts(&self) -> Vec<(usize, u8, String)> {
        let mut texts = Vec::new();
        let files = self.files();
        for (ix, item) in self.items.iter().enumerate() {
            let Some(path) = files.get(item.file()).map(|f| &f.path) else { continue };
            let row = |h: usize, r: usize| self.loaded.get(path).and_then(|d| d.hunks.get(h)).and_then(|h| h.rows.get(r));
            match *item {
                Item::Row(_, h, r) => texts.extend(row(h, r).map(|row| (ix, 0, stream::shown_text(&row.text)))),
                Item::Pair(_, h, old, new) => {
                    texts.extend(old.and_then(|r| row(h, r)).map(|row| (ix, 0, stream::shown_text(&row.text))));
                    if new != old {
                        texts.extend(new.and_then(|r| row(h, r)).map(|row| (ix, 1, stream::shown_text(&row.text))));
                    }
                }
                Item::Opened(_, gap, i) => texts.extend(self.expanded.get(&(path.clone(), gap)).and_then(|o| o.rows.get(i)).map(|row| (ix, 0, stream::shown_text(&row.text)))),
                _ => {}
            }
        }
        texts
    }

    /// Finds the query again in the shown rows. The match shown stays shown when it is still there.
    fn find_matches(&mut self) {
        self.matches = if self.query.is_empty() { Vec::new() } else { search::find(self.texts(), &self.query) };
        self.marks.clear();
        for (i, m) in self.matches.iter().enumerate() {
            self.marks.entry(m.item).or_default().push(i);
        }
        self.current = self.shown_match.as_ref().and_then(|(item, range)| self.matches.iter().position(|m| self.items[m.item].same_line(item) && m.range == *range));
    }

    fn set_query(&mut self, query: String, cx: &mut Context<Self>) {
        if query == self.query {
            return;
        }
        self.query = query;
        self.current = None;
        self.shown_match = None;
        // A search looks in every file, so the files not read yet are read now. A guest's daemon holds only a few: it searches what it read.
        if !self.query.is_empty() && !self.is_guest() {
            for window in 0..self.files().len().div_ceil(self.window) {
                self.read_window(window, cx);
            }
        }
        self.find_matches();
        self.step_match(1, cx);
        cx.notify();
    }

    fn step_match(&mut self, by: isize, cx: &mut Context<Self>) {
        let top = self.list.logical_scroll_top().item_ix;
        self.current = search::step(&self.matches, self.current, top, by);
        let shown = self.current.and_then(|i| self.matches.get(i)).map(|m| (m.item, m.range.clone()));
        self.shown_match = shown.as_ref().and_then(|(item, range)| Some((self.items.get(*item)?.clone(), range.clone())));
        if let Some((item, _)) = shown {
            self.scroll_to_item(item);
        }
        cx.notify();
    }

    fn toggle_split(&mut self, cx: &mut Context<Self>) {
        self.split = !self.split;
        self.rebuild(cx);
        cx.emit(DiffEvent::Keep("split", json!(self.split)));
    }

    fn toggle_wrap(&mut self, cx: &mut Context<Self>) {
        let wrap = !wrap_lines();
        crate::mods::set_shared(WRAP_KEY.to_owned(), json!(wrap));
        self.sync_wrap();
        cx.notify();
    }

    /// Follows the shared choice: rows change height when lines start or stop wrapping, so the list measures them again.
    fn sync_wrap(&mut self) {
        let wrap = wrap_lines();
        if wrap != self.wrap_drawn {
            self.wrap_drawn = wrap;
            self.hscroll = px(0.0);
            self.list.remeasure();
        }
    }

    /// The widest row the stream shows, in characters.
    fn widest_row(&self) -> usize {
        let width = |row: &data::Row| row.text.chars().map(|ch| if ch == '\t' { stream::TAB.len() } else { 1 }).sum::<usize>();
        let hunk_rows = |file: usize, hunk: usize| self.files().get(file).and_then(|f| self.loaded.get(&f.path)).and_then(|d| d.hunks.get(hunk)).map(|h| h.rows.as_slice()).unwrap_or_default();
        self.items
            .iter()
            .map(|item| match item {
                Item::Row(f, h, r) => hunk_rows(*f, *h).get(*r).map_or(0, width),
                Item::Pair(f, h, old, new) => {
                    let rows = hunk_rows(*f, *h);
                    [old, new].into_iter().flatten().filter_map(|r| rows.get(*r)).map(width).max().unwrap_or(0)
                }
                Item::Opened(f, gap, i) => self.files().get(*f).and_then(|file| self.expanded.get(&(file.path.clone(), *gap))).and_then(|o| o.rows.get(*i)).map_or(0, width),
                _ => 0,
            })
            .max()
            .unwrap_or(0)
    }

    /// How far the code can scroll sideways: the widest line past the width of the text column. Characters are counted, not
    /// measured, so a line of wide glyphs may stop a little short.
    fn max_hscroll(&self, window: &Window) -> Pixels {
        let size = z(tokens::text::BODY);
        let text_system = window.text_system();
        let advance = text_system.advance(text_system.resolve_font(&font(mono())), size, 'M').map_or(size * 0.6, |a| a.width);
        let viewport = self.list.viewport_bounds().size.width;
        let column = if self.split { viewport / 2.0 - z(SPLIT_GUTTER) - z(1.0) } else { viewport - z(UNIFIED_GUTTER) };
        (advance * self.longest_line as f32 + z(ROW_END) - column).max(px(0.0))
    }

    /// Horizontal wheel or trackpad motion over the stream (or the wheel with Shift) moves every row's code together.
    fn scroll_sideways(&mut self, event: &ScrollEvent, window: &mut Window, cx: &mut Context<Self>) {
        let delta = event.delta.pixel_delta(px(20.0));
        let shifted = event.modifiers.shift && delta.x == px(0.0);
        let dx = if shifted { delta.y } else { delta.x };
        if dx == px(0.0) {
            return;
        }
        if shifted {
            cx.stop_propagation();
        }
        self.hscroll = (self.hscroll - dx).clamp(px(0.0), self.max_hscroll(window));
        cx.notify();
    }

    /// The search marks on one side of an item: (range, is the match shown).
    fn marks_of(&self, item: usize, side: u8) -> Vec<(std::ops::Range<usize>, bool)> {
        self.marks.get(&item).into_iter().flatten().filter_map(|&i| self.matches.get(i).filter(|m| m.side == side).map(|m| (m.range.clone(), self.current == Some(i)))).collect()
    }

    fn path_of(&self, file: usize) -> Option<&str> {
        self.files().get(file).map(|f| f.path.as_str())
    }

    /// The file at the top of the stream: the sticky header's.
    fn current_file(&self) -> Option<usize> {
        self.items.get(self.list.logical_scroll_top().item_ix).map(Item::file)
    }

    /// The file the keys act on: where they last went, else the one at the top.
    fn key_file(&self) -> Option<usize> {
        self.cursor.filter(|&f| f < self.files().len()).or_else(|| self.current_file())
    }

    pub fn toggle_fold(&mut self, file: usize, cx: &mut Context<Self>) {
        let Some(path) = self.path_of(file).map(str::to_owned) else { return };
        if !self.folded.remove(&path) {
            self.folded.insert(path);
        }
        self.rebuild(cx);
    }

    /// Scrolls the stream to a file's header; an isolated stream shows that file instead.
    pub fn reveal(&mut self, file: usize, cx: &mut Context<Self>) {
        let Some(path) = self.path_of(file).map(str::to_owned) else { return };
        self.leave_box();
        self.overview = false;
        self.overview_settled = true;
        if self.isolate.is_some() && self.isolate.as_deref() != Some(path.as_str()) {
            self.isolate = Some(path);
            self.rebuild(cx);
        }
        self.read_window(file / self.window, cx);
        self.cursor = Some(file);
        if let Some(ix) = self.items.iter().position(|i| *i == Item::Header(file)) {
            self.list.scroll_to(ListOffset { item_ix: ix, offset_in_item: px(0.0) });
        }
        cx.notify();
    }

    /// Reads hidden lines of a gap with `diff.context`: a step of them from either side, all that is left, or at the end of a file the next few.
    pub fn expand(&mut self, file: usize, gap: usize, step: Step, cx: &mut Context<Self>) {
        let Some(path) = self.path_of(file).map(str::to_owned) else { return };
        let Some(diff) = self.loaded.get(&path) else { return };
        let Some((from, to)) = stream::step_lines(&diff.hunks, gap, self.expanded.get(&(path.clone(), gap)), step) else { return };
        // Two reads of one gap would both start from what is open now and could overlap.
        if self.opening.iter().any(|(p, g, _)| *p == path && *g == gap) {
            return;
        }
        let key = (path.clone(), gap);
        self.opening.insert((path.clone(), gap, step));
        let last = gap == diff.hunks.len();
        let (read, source, session, target) = (self.read, self.source.clone(), self.session.clone(), self.target.clone());
        let styles = ktrlr_shell::SyntaxStyles(crate::markdown::highlight::syntax_colors());
        let task = crate::daemon::spawn_calls(cx.background_executor(), move || {
            source.context(&session, &target, &path, from, to).map(|rows| {
                let spans = stream::highlight_rows(&path, &rows, &styles);
                (rows, spans)
            })
        });
        cx.spawn(async move |this, cx| {
            let result = task.await;
            this.update(cx, |this, cx| {
                this.opening.remove(&(key.0.clone(), gap, step));
                if read != this.read {
                    return;
                }
                match result {
                    Ok((rows, spans)) => {
                        let asked = (to - from + 1) as usize;
                        let short = rows.len() < asked;
                        let opened = this.expanded.entry(key.clone()).or_default();
                        // The last gap grows at its end; the others take the lines between what is open below and above.
                        let at = if last { opened.rows.len() } else { opened.down.min(opened.rows.len()) };
                        let count = rows.len();
                        opened.rows.splice(at..at, rows);
                        opened.spans.splice(at..at, spans);
                        if last || step != Step::Up {
                            opened.down = at + count;
                        }
                        let nothing_left = this.loaded.get(&key.0).is_none_or(|d| stream::gap_lines(&d.hunks, gap, this.expanded.get(&key)).is_none());
                        if let Some(opened) = this.expanded.get_mut(&key) {
                            opened.complete = short || nothing_left;
                        }
                    }
                    Err(e) => this.error = Some(e),
                }
                this.rebuild(cx);
            })
            .ok();
        })
        .detach();
    }

    /// Takes the person to item `ix`, as a key or a click asked.
    fn scroll_to_item(&mut self, ix: usize) {
        self.leave_box();
        self.put_at_top(ix);
    }

    fn put_at_top(&mut self, ix: usize) {
        self.list.scroll_to(ListOffset { item_ix: ix, offset_in_item: px(0.0) });
        // The sticky header covers the top of the stream: a hunk lands just below it.
        self.nudge = (!matches!(self.items.get(ix), Some(Item::Header(_)))).then_some(Nudge { ix, laid_out: false });
    }

    /// Moves the item a scroll put at the top down from under the sticky header. `scroll_by` counts an item the list has not
    /// measured as no height, so it waits one layout: the list measures the items above its top (its overdraw) as it lays
    /// out. Before that, a step back from a far item lands on the last measured one, hundreds of items away.
    fn settle_nudge(&mut self, cx: &mut Context<Self>) {
        let Some(nudge) = self.nudge.as_mut() else { return };
        if !nudge.laid_out {
            nudge.laid_out = true;
            Self::draw_again(cx);
            return;
        }
        let ix = nudge.ix;
        self.nudge = None;
        // A scroll of the person's own since then wins.
        if self.list.logical_scroll_top() == (ListOffset { item_ix: ix, offset_in_item: px(0.0) }) {
            self.list.scroll_by(-z(HEADER));
        }
    }

    /// The next (`by` 1) or previous (-1) file; in an isolated stream, the one shown instead.
    fn step_file(&mut self, by: isize, cx: &mut Context<Self>) {
        let order = stream::file_order(self.files(), self.tree, &self.hidden());
        if order.is_empty() {
            return;
        }
        let at = self.key_file().and_then(|f| order.iter().position(|&o| o == f)).unwrap_or(0);
        let next = order[(at as isize + by).clamp(0, order.len() as isize - 1) as usize];
        if self.isolate.is_some() {
            self.isolate = self.path_of(next).map(str::to_owned);
            self.rebuild(cx);
        }
        self.reveal(next, cx);
    }

    fn step_hunk(&mut self, by: isize, cx: &mut Context<Self>) {
        let top = self.list.logical_scroll_top().item_ix;
        let hunks = self.items.iter().enumerate().filter(|(_, i)| matches!(i, Item::Hunk(..))).map(|(ix, _)| ix);
        // The hunk under the sticky header counts as passed.
        let next = if by > 0 { hunks.filter(|&ix| ix > top + 1).min() } else { hunks.filter(|&ix| ix < top).max() };
        if let Some(ix) = next {
            self.scroll_to_item(ix);
            cx.notify();
        }
    }

    /// The id of the commit on screen, as the daemon resolved it or, while it reads, as the pane asked for it.
    fn shown_commit(&self) -> Option<&str> {
        if self.target.base != Base::Commit {
            return None;
        }
        self.changes.as_ref().and_then(|c| c.resolved.commit.as_deref()).or(self.target.commit.as_deref())
    }

    /// Where the commit on screen is in `commits`.
    fn commit_at(&self) -> Option<usize> {
        let id = self.shown_commit()?;
        self.commits.iter().position(|c| c.id == id)
    }

    /// Steps through the branch's commits: `by` 1 goes to the newer one. From any other comparison, forward starts at the
    /// branch's first commit and back at its newest; with no branch to count from both start at the newest.
    fn step_commit(&mut self, by: isize, cx: &mut Context<Self>) {
        let Some(last) = self.commits.len().checked_sub(1) else { return };
        let at = match self.commit_at() {
            Some(at) => at.saturating_add_signed(by).min(last),
            None if by > 0 && self.commits_of_branch => 0,
            None => last,
        };
        self.show_commit(self.commits[at].id.clone(), cx);
    }

    /// Shows one commit's own diff, from the Overview too.
    fn show_commit(&mut self, id: String, cx: &mut Context<Self>) {
        self.overview = false;
        self.overview_settled = true;
        self.set_target(Target { base: Base::Commit, against: self.kept_against(Base::Commit), commit: Some(id), ..Target::default() }, cx);
        cx.notify();
    }

    fn show_branch(&mut self, cx: &mut Context<Self>) {
        self.set_target(Target { base: Base::Branch, against: self.kept_against(Base::Branch), commit: None, ..Target::default() }, cx);
    }

    /// Shows the file at the top alone, or every file again.
    fn toggle_isolate(&mut self, cx: &mut Context<Self>) {
        self.isolate = match self.isolate {
            Some(_) => None,
            None => self.key_file().and_then(|f| self.path_of(f)).map(str::to_owned),
        };
        let file = self.key_file();
        self.rebuild(cx);
        if let Some(file) = file {
            self.reveal(file, cx);
        }
    }

    /// The daemon says this session's reviews changed. The viewed marks come from the same state and no event of their own, so another pane's mark shows here too.
    fn on_review_changed(&mut self, cx: &mut Context<Self>) {
        self.read_reviews(cx);
        self.read_viewed(cx);
    }

    /// Reads the session's open agent reviews. A failed read keeps what the view had: reviews are an extra, and the diff shows without them.
    fn read_reviews(&mut self, cx: &mut Context<Self>) {
        if self.session.is_empty() {
            return;
        }
        self.reviews_seen = crate::daemon::review_changes(&self.session);
        self.review_read += 1;
        self.reviews_reading.start();
        let read = self.review_read;
        let (source, session) = (self.source.clone(), self.session.clone());
        let task = crate::daemon::spawn_calls(cx.background_executor(), move || source.state(&session));
        cx.spawn(async move |this, cx| {
            let result = task.await;
            this.update(cx, |this, cx| {
                if read == this.review_read {
                    let news = this.reviews_reading.end();
                    match result {
                        Ok(state) => {
                            this.reviews_failed = false;
                            this.apply_state(state, cx);
                        }
                        Err(e) => {
                            // A read retries on every daemon event, so a lasting failure is logged once, not on each.
                            if !this.reviews_failed {
                                tracing::warn!("diff pane: reading reviews failed: {e}");
                            }
                            this.reviews_failed = !e.session_gone;
                        }
                    }
                    if news && (crate::daemon::review_changes(&this.session) != this.reviews_seen || this.reviews_failed) {
                        this.on_review_changed(cx);
                    }
                    this.settle_first_read(|first| first.reviews = false);
                }
            })
            .ok();
        })
        .detach();
    }

    /// Takes the daemon's word on the reviews.
    fn apply_state(&mut self, state: ReviewState, cx: &mut Context<Self>) {
        self.unseen = state.unseen;
        if !self.overview_settled {
            self.overview_settled = true;
            self.overview |= Self::has_overview(&state);
        }
        self.reviews = Some(state);
        self.rebuild(cx);
    }

    fn mark_seen(&mut self, cx: &mut Context<Self>) {
        if std::mem::take(&mut self.unseen) {
            let (source, session) = (self.source.clone(), self.session.clone());
            crate::daemon::spawn_calls(cx.background_executor(), move || source.seen(&session)).detach();
        }
    }

    /// Clears the branch's description. It leaves the Overview at once; the daemon's answer, or a read again after a failure, settles it.
    fn clear_description(&mut self, cx: &mut Context<Self>) {
        if let Some(state) = &mut self.reviews {
            state.description = None;
        }
        cx.notify();
        let (source, session) = (self.source.clone(), self.session.clone());
        let task = crate::daemon::spawn_calls(cx.background_executor(), move || source.clear_description(&session));
        cx.spawn(async move |this, cx| {
            let result = task.await;
            this.update(cx, |this, cx| match result {
                Ok(state) => {
                    this.review_error = None;
                    this.apply_state(state, cx);
                }
                Err(e) => {
                    this.review_error = Some(format!("Couldn't clear the description: {e}"));
                    this.read_reviews(cx);
                    cx.notify();
                }
            })
            .ok();
        })
        .detach();
    }

    /// Dismisses a comment or a review. It leaves the stream at once; the daemon's answer, or a read again after a failure, settles it.
    fn dismiss(&mut self, target: Dismiss, cx: &mut Context<Self>) {
        if let Some(state) = &mut self.reviews {
            match &target {
                Dismiss::Comment(id) => state.open.iter_mut().flat_map(|r| r.comments.iter_mut()).filter(|c| &c.id == id).for_each(|c| c.status = CommentStatus::Dismissed),
                Dismiss::Review(id) => state.open.retain(|r| &r.id != id),
            }
            state.open.retain(|r| r.comments.is_empty() || r.open_comments().next().is_some());
        }
        self.rebuild(cx);
        let (source, session) = (self.source.clone(), self.session.clone());
        let task = crate::daemon::spawn_calls(cx.background_executor(), move || source.dismiss(&session, target));
        cx.spawn(async move |this, cx| {
            let result = task.await;
            this.update(cx, |this, cx| match result {
                Ok(state) => {
                    this.review_error = None;
                    this.apply_state(state, cx);
                }
                Err(e) => {
                    this.review_error = Some(format!("Couldn't dismiss: {e}"));
                    this.read_reviews(cx);
                    cx.notify();
                }
            })
            .ok();
        })
        .detach();
    }

    /// Starts a walk at the first open comment of the branch comparison.
    fn start_walk(&mut self, cx: &mut Context<Self>) -> Result<(), String> {
        if !self.shows_branch() {
            return Err("agent comments are drawn in place only against the branch: switch to it with diff.target".into());
        }
        if self.cards.is_empty() {
            return Err("no agent comment is waiting".into());
        }
        self.overview = false;
        self.overview_settled = true;
        self.walk = Some(0);
        self.focus_walk(cx);
        Ok(())
    }

    fn stop_walk(&mut self, cx: &mut Context<Self>) {
        self.walk = None;
        self.walk_pending = false;
        cx.notify();
    }

    fn step_walk(&mut self, by: isize, cx: &mut Context<Self>) {
        let Some(at) = self.walk else { return };
        self.walk = Some((at as isize + by).clamp(0, self.cards.len() as isize - 1) as usize);
        self.focus_walk(cx);
    }

    /// Brings the walk's card into view, reading its file first when it is not read yet.
    fn focus_walk(&mut self, cx: &mut Context<Self>) {
        self.walk_pending = true;
        if let Some(file) = self.walk.and_then(|at| self.cards.get(at)).and_then(|c| self.files().iter().position(|f| Some(&f.path) == c.comment.path.as_ref())) {
            self.read_window(file / self.window, cx);
            if self.isolate.as_ref().is_some_and(|only| self.path_of(file) != Some(only.as_str())) {
                self.isolate = self.path_of(file).map(str::to_owned);
                self.rebuild(cx);
            }
        }
        self.scroll_to_walk();
        cx.notify();
    }

    fn scroll_to_walk(&mut self) {
        let Some(at) = self.walk else { return };
        if let Some(ix) = self.items.iter().position(|i| matches!(i, Item::Card(_, card) if *card == at)) {
            let first = self.walk_view_start(ix, at);
            self.scroll_to_item(first);
            self.walk_pending = false;
        }
    }

    /// Where a walk scrolls to: a card sits under the row it ends on, so the rows it is about (and two lines before
    /// them) come first, as far back as the file's header, never further.
    fn walk_view_start(&self, card_ix: usize, at: usize) -> usize {
        let Some(card) = self.cards.get(at) else { return card_ix };
        let span = if card.comment.start_line == 0 { 0 } else { card.comment.end_line.saturating_sub(card.comment.start_line) as usize + 1 };
        let mut rows_left = span + 2;
        let mut ix = card_ix;
        while rows_left > 0 && ix > 0 {
            match self.items[ix - 1] {
                Item::Header(_) | Item::Gap(_) => break,
                Item::Row(..) | Item::Pair(..) | Item::Opened(..) => rows_left -= 1,
                _ => {}
            }
            ix -= 1;
        }
        ix
    }

    /// A walk follows the comments that are left: it ends with the last one and never points past the end.
    fn keep_walk(&mut self) {
        self.walk = match self.walk {
            Some(at) if !self.cards.is_empty() => Some(at.min(self.cards.len() - 1)),
            _ => None,
        };
        if self.walk.is_none() {
            self.walk_pending = false;
        }
    }

    // Comments: a person's own, and sending the review.

    fn comment_input(&self, placeholder: &'static str, text: &str, window: &mut Window, cx: &mut Context<Self>) -> Entity<TextareaState> {
        let text = text.to_owned();
        let input = cx.new(|cx| TextareaState::new(window, cx).placeholder(placeholder).auto_grow(2, 10));
        input.update(cx, |state, cx| {
            state.set_value(text, window, cx);
            state.focus(window, cx);
        });
        input
    }

    /// Opens the one comment box, with `text` in it, and closes the one that was open.
    fn open_composer(&mut self, purpose: Purpose, text: &str, window: &mut Window, cx: &mut Context<Self>) {
        let placeholder = match &purpose {
            Purpose::Reply { .. } => "Reply with context for the agent",
            _ => "Leave a comment",
        };
        let input = self.comment_input(placeholder, text, window, cx);
        let submit = cx.subscribe_in(&input, window, |this, _, event: &InputEvent, window, cx| {
            match event {
                InputEvent::PressEnter { secondary: true, .. } => this.save_composer(window, cx),
                // The box grows with its text.
                InputEvent::Change if this.overview && this.composer.as_ref().is_some_and(|c| !c.busy) => this.show_box_on_overview(cx),
                _ => {}
            }
        });
        // A box that replaces another keeps the first one's place: the stream may have moved to show that box.
        self.return_to = self.return_to.take().or_else(|| self.reading_place());
        self.composer = Some(Composer { purpose, input, error: None, busy: false, _submit: submit });
        self.rebuild(cx);
        self.show_box(cx);
    }

    fn close_composer(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.composer = None;
        self.selection = None;
        let back = self.return_to.take();
        self.leave_box();
        self.rebuild(cx);
        if let Some(back) = back.and_then(|place| place.find(&self.items, self.files())) {
            self.nudge = None;
            self.list.scroll_to(back);
        }
        self.focus.focus(window, cx);
    }

    /// Esc in a comment box, the note box or the Send menu closes it. Answers whether one was open.
    fn escape_typing(&mut self, window: &mut Window, cx: &mut Context<Self>) -> bool {
        if self.publish.is_some() {
            self.close_publish(window, cx);
            return true;
        }
        if self.note.is_some() {
            self.close_note(window, cx);
            return true;
        }
        if self.send_menu || self.file_menu.is_some() {
            (self.send_menu, self.file_menu) = (false, None);
            cx.notify();
            return true;
        }
        if self.composer.as_ref().is_some_and(|c| c.input.read(cx).focus_handle(cx).is_focused(window)) {
            self.close_composer(window, cx);
            return true;
        }
        false
    }

    /// A comment box or the note box has the keyboard: the diff's own keys must leave the letters to it.
    fn typing(&self, window: &Window, cx: &App) -> bool {
        self.composer.as_ref().is_some_and(|c| c.input.read(cx).focus_handle(cx).is_focused(window))
            || self.note.as_ref().is_some_and(|n| n.input.read(cx).focus_handle(cx).is_focused(window))
            || self.publish.as_ref().is_some_and(|p| p.summary_focused(window, cx))
    }

    /// Saves the open comment box: a new comment, a reply or an edit. The box stays, with the reason, when the daemon refuses.
    fn save_composer(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let target = self.current_target();
        let Some(composer) = self.composer.as_mut().filter(|c| !c.busy) else { return };
        let text = composer.input.read(cx).value().trim().to_owned();
        if text.is_empty() {
            composer.error = Some("Write a comment first.".into());
            cx.notify();
            return;
        }
        let new = |kind, path, span: Option<((Side, u32), (Side, u32))>, version| CommentWrite::New { kind, path, start: span.map(|s| s.0), end: span.map(|s| s.1), version, text: text.clone() };
        let write = match composer.purpose.clone() {
            Purpose::Lines { path, side, start, end, version } => new(CommentKind::Lines, Some(path), Some(((side, start), (side, end))), Some(version)),
            Purpose::File { path, version } => new(CommentKind::File, Some(path), None, Some(version).filter(|v| !v.is_empty())),
            Purpose::Reply { parent } => CommentWrite::Reply { parent, text },
            Purpose::Edit { id } => CommentWrite::Edit { id, text },
        };
        composer.error = None;
        composer.busy = true;
        let saved = composer.input.entity_id();
        let (source, session) = (self.source.clone(), self.session.clone());
        let task = crate::daemon::spawn_calls(cx.background_executor(), move || source.comment(&session, &target, write));
        cx.spawn_in(window, async move |this, cx| {
            let result = task.await;
            this.update_in(cx, |this, window, cx| {
                // A selection may have opened another box while this one saved: only the box that was
                // saved closes, and its draft shows either way.
                let still_open = this.composer.as_ref().is_some_and(|c| c.input.entity_id() == saved);
                match result {
                    Ok(state) => {
                        if still_open {
                            this.close_composer(window, cx);
                        }
                        this.review_error = None;
                        this.apply_state(state, cx);
                    }
                    Err(e) => {
                        match this.composer.as_mut().filter(|_| still_open) {
                            Some(composer) => {
                                composer.busy = false;
                                composer.error = Some(e);
                                // A script's save left the box where it was, perhaps out of sight.
                                if this.return_to.is_some() {
                                    this.show_box(cx);
                                }
                            }
                            None => this.review_error = Some(format!("Couldn't save your comment: {e}")),
                        }
                        cx.notify();
                    }
                }
            })
            .ok();
        })
        .detach();
        cx.notify();
    }

    fn delete_draft(&mut self, id: String, cx: &mut Context<Self>) {
        let (source, session) = (self.source.clone(), self.session.clone());
        let task = crate::daemon::spawn_calls(cx.background_executor(), move || source.uncomment(&session, &id));
        cx.spawn(async move |this, cx| {
            let result = task.await;
            this.update(cx, |this, cx| match result {
                Ok(state) => {
                    this.review_error = None;
                    this.apply_state(state, cx);
                }
                Err(e) => {
                    this.review_error = Some(format!("Couldn't delete the comment: {e}"));
                    this.read_reviews(cx);
                    cx.notify();
                }
            })
            .ok();
        })
        .detach();
    }

    fn edit_draft(&mut self, id: &str, window: &mut Window, cx: &mut Context<Self>) -> Result<(), String> {
        let text = self.drafts.iter().find(|c| c.id == id).map(|c| c.text.clone()).ok_or_else(|| format!("no draft comment {id}"))?;
        self.open_composer(Purpose::Edit { id: id.to_owned() }, &text, window, cx);
        Ok(())
    }

    /// Opens a reply box under an open agent comment.
    fn reply_to(&mut self, parent: &str, window: &mut Window, cx: &mut Context<Self>) -> Result<(), String> {
        if !self.cards.iter().any(|c| c.comment.id == parent) && !self.reviews.iter().flat_map(|r| &r.open).any(|r| r.open_comments().any(|c| c.id == parent)) {
            return Err(format!("no open agent comment {parent}"));
        }
        self.open_composer(Purpose::Reply { parent: parent.to_owned() }, "", window, cx);
        Ok(())
    }

    fn has_row(&self, path: &str, (side, line): (Side, u32)) -> bool {
        self.loaded.get(path).is_some_and(|d| {
            d.hunks.iter().flat_map(|h| &h.rows).any(|row| {
                line > 0
                    && match side {
                        Side::Additions => row.new_line == line,
                        Side::Deletions => row.old_line == line,
                    }
            })
        })
    }

    /// Opens a box for a new comment on lines `start` to `end` of one side of a file the person has read.
    fn open_lines(&mut self, path: &str, side: Side, start: u32, end: u32, window: &mut Window, cx: &mut Context<Self>) -> Result<(), String> {
        if self.share.is_some() {
            return Err(SHARED_REVIEW.into());
        }
        let version = self.loaded.get(path).filter(|d| d.state == "text" && !d.version.is_empty()).map(|d| d.version.clone()).ok_or_else(|| format!("{path} is not read yet"))?;
        let (start, end) = (start.min(end), start.max(end));
        self.selection = Some(Selection { path: path.to_owned(), side, anchor: start, head: end, dragging: false });
        self.folded.remove(path);
        self.open_composer(Purpose::Lines { path: path.to_owned(), side, start, end, version }, "", window, cx);
        Ok(())
    }

    /// Opens a box for a comment on a whole file. A file comment has no rows, so a binary file or one not read yet takes one
    /// too; a folded file opens so the box shows under its header. A box already open for the file shows again with its words.
    fn open_file_note(&mut self, path: &str, window: &mut Window, cx: &mut Context<Self>) -> Result<(), String> {
        if self.share.is_some() {
            return Err(SHARED_REVIEW.into());
        }
        if !self.files().iter().any(|f| f.path == path) {
            return Err(format!("{path} is not in this diff"));
        }
        let version = self.loaded.get(path).map(|d| d.version.clone()).unwrap_or_default();
        self.folded.remove(path);
        self.file_menu = None;
        if let Some(input) = self.composer.as_ref().filter(|c| matches!(&c.purpose, Purpose::File { path: open, .. } if open == path)).map(|c| c.input.clone()) {
            if self.return_to.is_none() {
                self.return_to = self.reading_place();
            }
            self.rebuild(cx);
            input.update(cx, |state, cx| state.focus(window, cx));
            self.show_box(cx);
            return Ok(());
        }
        self.open_composer(Purpose::File { path: path.to_owned(), version }, "", window, cx);
        Ok(())
    }

    /// The row the keys comment on: the first row at or under the top of the stream, or under the file the keys last went to.
    fn cursor_row(&self) -> Option<(String, Side, u32)> {
        let top = self.list.logical_scroll_top().item_ix;
        let start = match self.cursor.filter(|&f| f < self.files().len()) {
            Some(file) => self.items.iter().position(|i| *i == Item::Header(file)).unwrap_or(top),
            None => top,
        };
        self.items.iter().skip(start).find_map(|item| {
            let (file, hunk, row) = match *item {
                Item::Row(f, h, r) => (f, h, r),
                Item::Pair(f, h, old, new) => (f, h, new.or(old)?),
                _ => return None,
            };
            let path = self.path_of(file)?;
            let (side, line) = row_coord(self.loaded.get(path)?.hunks.get(hunk)?.rows.get(row)?);
            Some((path.to_owned(), side, line))
        })
    }

    /// `diff.comment`: a lines comment on the selection, else on `path` and `line` (`end_line`, `side`), else on the row the keys are at.
    fn comment_here(&mut self, args: &Value, window: &mut Window, cx: &mut Context<Self>) -> Result<(), String> {
        match args["kind"].as_str() {
            None | Some("lines") => {}
            Some("file") => return self.note_here(args, window, cx),
            Some(other) => return Err(format!("diff.comment kind is lines or file, not {other:?}: send's note says something about the changes as a whole")),
        }
        let side = match args["side"].as_str() {
            Some("deletions") => Side::Deletions,
            Some("additions") | None => Side::Additions,
            Some(other) => return Err(format!("diff.comment side is additions or deletions, not {other:?}")),
        };
        let line = |key: &str| args[key].as_u64().map(|n| n as u32);
        let (path, side, start, end) = match (args["path"].as_str(), line("line")) {
            (Some(path), Some(start)) => (path.to_owned(), side, start, line("end_line").unwrap_or(start)),
            (Some(_), None) | (None, Some(_)) => return Err("diff.comment takes path and line together".into()),
            (None, None) => match self.selection.clone().filter(|s| !s.dragging) {
                Some(sel) => (sel.path.clone(), sel.side, sel.span().0, sel.span().1),
                None => {
                    let (path, side, line) = self.cursor_row().ok_or("no row to comment on: the diff has no rows in view")?;
                    (path, side, line, line)
                }
            },
        };
        for line in [start, end] {
            if !self.has_row(&path, (side, line)) {
                return Err(format!("{path} has no row at {} line {line} in this diff", if side == Side::Deletions { "old" } else { "new" }));
            }
        }
        self.open_lines(&path, side, start, end, window, cx)?;
        self.submit_text(args, window, cx)
    }

    /// `diff.note`: a comment on the file the keys are at, or on `path`.
    fn note_here(&mut self, args: &Value, window: &mut Window, cx: &mut Context<Self>) -> Result<(), String> {
        let path = match args["path"].as_str() {
            Some(path) => path.to_owned(),
            // Under the Overview no file is at the top yet: the first one is.
            None => self
                .key_file()
                .or_else(|| stream::file_order(self.files(), self.tree, &self.hidden()).first().copied())
                .and_then(|f| self.path_of(f))
                .map(str::to_owned)
                .ok_or("the diff has no files")?,
        };
        self.open_file_note(&path, window, cx)?;
        self.submit_text(args, window, cx)
    }

    /// A script that gives `text` saves the comment at once instead of leaving the box open.
    fn submit_text(&mut self, args: &Value, window: &mut Window, cx: &mut Context<Self>) -> Result<(), String> {
        if let (Some(text), Some(composer)) = (args["text"].as_str(), self.composer.as_ref()) {
            composer.input.update(cx, |state, cx| state.set_value(text.to_owned(), window, cx));
            // The person may be reading elsewhere: a comment that saves at once must not move the stream.
            (self.box_reveal, self.overview_reveal) = (None, None);
            self.save_composer(window, cx);
        }
        Ok(())
    }

    /// The button went down on a line number: a selection starts there, always. An open box with
    /// text is saved as a draft first, so its words are kept and the press is never ignored.
    fn drag_start(&mut self, path: &str, coord: (Side, u32), window: &mut Window, cx: &mut Context<Self>) {
        if self.composer.as_ref().is_some_and(|c| !c.busy && !c.input.read(cx).value().trim().is_empty()) {
            self.save_composer(window, cx);
        }
        // The open box closes when its save ends, and the rows must not move under the drag then.
        self.leave_box();
        self.text_selection = None;
        self.selection = Some(Selection { path: path.to_owned(), side: coord.0, anchor: coord.1, head: coord.1, dragging: true });
        cx.notify();
    }

    /// The button went down on code: a text selection starts at that character. Line numbers start line comments instead.
    fn text_press(&mut self, item: Item, ix: usize, column: Column, offset: usize, cx: &mut Context<Self>) {
        if self.items.get(ix) != Some(&item) {
            return;
        }
        self.text_selection = Some(TextSelection::start(column, TextPos { item, ix, offset }));
        cx.notify();
    }

    fn text_drag(&mut self, item: Item, ix: usize, column: Column, offset: usize, cx: &mut Context<Self>) {
        let Some(sel) = self.text_selection.as_mut().filter(|s| s.dragging && s.column == column) else { return };
        if (sel.head.ix, sel.head.offset) != (ix, offset) && self.items.get(ix) == Some(&item) {
            sel.head = TextPos { item, ix, offset };
            cx.notify();
        }
    }

    /// The button went up over text: a press without a drag selects nothing.
    fn end_text_drag(&mut self, cx: &mut Context<Self>) -> bool {
        let Some(sel) = self.text_selection.as_mut().filter(|s| s.dragging) else { return false };
        sel.dragging = false;
        if sel.is_empty() {
            self.text_selection = None;
        }
        cx.notify();
        true
    }

    /// The row text of a stream item as one column shows it.
    fn code_text(&self, item: &Item, column: Column) -> Option<&str> {
        let rows = |f: usize, h: usize| self.loaded.get(self.path_of(f)?)?.hunks.get(h).map(|h| h.rows.as_slice());
        let row = match item {
            Item::Row(f, h, r) => rows(*f, *h)?.get(*r)?,
            Item::Pair(f, h, old, new) => rows(*f, *h)?.get((if column == Column::Old { *old } else { *new })?)?,
            Item::Opened(f, gap, i) => self.expanded.get(&(self.path_of(*f)?.to_owned(), *gap))?.rows.get(*i)?,
            _ => return None,
        };
        Some(&row.text)
    }

    fn selected_code(&self) -> Option<String> {
        let sel = self.text_selection.as_ref().filter(|s| !s.is_empty())?;
        let ((first, _), (last, _)) = sel.ordered();
        let lines = (first..=last).filter_map(|ix| Some((ix, self.code_text(self.items.get(ix)?, sel.column)?)));
        Some(sel.text(lines))
    }

    /// Puts the selected code on the clipboard. False when nothing is selected.
    fn copy_text_selection(&self, cx: &mut Context<Self>) -> bool {
        let Some(text) = self.selected_code() else { return false };
        cx.write_to_clipboard(ClipboardItem::new_string(text));
        true
    }

    /// Cmd-C (Ctrl-C off macOS) copies the selected code, and Escape drops it, while the stream has the keys.
    fn text_key(&mut self, keystroke: &Keystroke, window: &Window, cx: &mut Context<Self>) -> bool {
        if self.text_selection.is_none() || !self.focus.is_focused(window) || self.typing(window, cx) {
            return false;
        }
        let m = keystroke.modifiers;
        match keystroke.key.as_str() {
            "c" if m.secondary(cx) && !m.shift && !m.alt => self.copy_text_selection(cx),
            "escape" => {
                self.text_selection = None;
                cx.notify();
                true
            }
            _ => false,
        }
    }

    /// What a code row does with the pointer, for the part of the stream at `ix`.
    fn text_hook(&self, ix: usize, item: &Item, column: Column, text: &str, cx: &mut Context<Self>) -> TextHook {
        let range = self.text_selection.as_ref().and_then(|s| s.range_in(column, ix, &stream::shown_text(text)));
        let view = cx.entity().downgrade();
        let press: Rc<dyn Fn(usize, &mut Window, &mut App)> = {
            let (view, item) = (view.clone(), item.clone());
            Rc::new(move |offset, _, cx| {
                view.update(cx, |this, cx| this.text_press(item.clone(), ix, column, offset, cx)).ok();
            })
        };
        let drag: Rc<dyn Fn(usize, &mut App)> = {
            let item = item.clone();
            Rc::new(move |offset, cx| {
                view.update(cx, |this, cx| this.text_drag(item.clone(), ix, column, offset, cx)).ok();
            })
        };
        TextHook::new(range, press, drag)
    }

    fn drag_over(&mut self, path: &str, coord: (Side, u32), cx: &mut Context<Self>) {
        if let Some(sel) = self.selection.as_mut().filter(|s| s.dragging && s.path == path && s.side == coord.0 && s.head != coord.1) {
            sel.head = coord.1;
            cx.notify();
        }
    }

    /// The button went up: the rows dragged over get a comment box under the last one.
    fn drag_end(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.end_text_drag(cx) {
            return;
        }
        let Some(sel) = self.selection.as_mut().filter(|s| s.dragging) else { return };
        sel.dragging = false;
        let (path, side, (from, to)) = (sel.path.clone(), sel.side, sel.span());
        if let Some(share) = &self.share {
            let threads = share.threads.clone();
            let version = self.loaded.get(&path).filter(|d| d.state == "text").map(|d| d.version.clone()).unwrap_or_default();
            let (start, end) = (crate::sharing::threads::DiffRow { side, line: from }, crate::sharing::threads::DiffRow { side, line: to });
            let started = threads.update(cx, |threads, cx| threads.comment_on_rows(&path, start, end, &version, window, cx));
            self.selection = None;
            if let Err(e) = started {
                cx.emit(DiffEvent::Toast(json!({ "title": "Couldn't start a comment", "body": e, "level": "error" })));
            }
            cx.notify();
            return;
        }
        if let Err(e) = self.open_lines(&path, side, from, to, window, cx) {
            self.selection = None;
            self.review_error = Some(format!("Couldn't start a comment: {e}"));
            cx.notify();
        }
    }

    /// What Send would type: the draft's comments and the agent comments still open.
    fn send_count(&self) -> usize {
        self.drafts.len() + self.reviews.as_ref().map_or(0, |r| r.open.iter().map(|review| review.open_comments().count()).sum())
    }

    /// Why Send cannot go to the agent now.
    fn send_blocker(&self, targets: &data::SendTargets) -> Option<&'static str> {
        if self.sending {
            Some("Sending\u{2026}")
        } else if self.send_count() == 0 {
            Some("Nothing to send: write a comment, or wait for an agent's review")
        } else if targets.blocked {
            Some("The agent waits on a prompt: answer it first, then send")
        } else {
            None
        }
    }

    /// Types the review into the agent (or `request`'s other place). One send runs at a time.
    fn send(&mut self, request: SendRequest, window: &mut Window, cx: &mut Context<Self>) -> Result<(), String> {
        if self.sending {
            return Err("a send is already running".into());
        }
        let mut request = request;
        let elsewhere = request.to.is_some() || request.agent.is_some();
        let targets = self.source.send_targets(&self.session);
        if !elsewhere {
            request.agent = targets.agent.clone();
        }
        if self.send_count() == 0 {
            return Err("nothing to send: write a comment, or wait for an agent's review".into());
        }
        if targets.blocked && !elsewhere {
            return Err("the agent waits on a prompt: answer it first, or send to another place".into());
        }
        let destination = match targets.others.iter().find(|t| t.to == request.to && t.agent == request.agent) {
            _ if !elsewhere => "the agent".to_owned(),
            Some(target) => target.label.clone(),
            None => request.to.clone().or_else(|| request.agent.clone()).unwrap_or_default(),
        };
        self.sending = true;
        self.send_menu = false;
        let (source, session) = (self.source.clone(), self.session.clone());
        let task = crate::daemon::spawn_calls(cx.background_executor(), move || source.send(&session, request));
        cx.spawn_in(window, async move |this, cx| {
            let result = task.await;
            this.update_in(cx, |this, _, cx| {
                this.sending = false;
                match result {
                    Ok(sent) => {
                        this.last_sent = Some(sent.sent);
                        this.review_error = None;
                        this.read_reviews(cx);
                        cx.emit(DiffEvent::Toast(sent_toast(&sent, &destination)));
                        if !sent.address.is_empty() {
                            cx.emit(DiffEvent::Reveal(sent.address.clone()));
                        }
                    }
                    Err(e) => cx.emit(DiffEvent::Toast(send_failed_toast(&e))),
                }
                cx.notify();
            })
            .ok();
        })
        .detach();
        cx.notify();
        Ok(())
    }

    fn open_note(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let input = self.comment_input("What to focus on, what to leave alone, when to stop", "", window, cx);
        let submit = cx.subscribe_in(&input, window, |this, _, event: &InputEvent, window, cx| {
            if let InputEvent::PressEnter { secondary: true, .. } = event {
                this.send_note(window, cx);
            }
        });
        self.note = Some(NoteBox { input, _submit: submit });
        self.send_menu = false;
        cx.notify();
    }

    fn close_note(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.note = None;
        self.focus.focus(window, cx);
        cx.notify();
    }

    fn send_note(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(note) = self.note.as_ref() else { return };
        let text = note.input.read(cx).value().trim().to_owned();
        self.close_note(window, cx);
        if let Err(e) = self.send(SendRequest { note: Some(text).filter(|t| !t.is_empty()), ..SendRequest::default() }, window, cx) {
            self.review_error = Some(format!("Couldn't send: {e}"));
        }
    }

    /// A pick in the Send menu: its id says what.
    fn pick_send(&mut self, id: &str, window: &mut Window, cx: &mut Context<Self>) {
        self.send_menu = false;
        let request = if id == "note" {
            return self.open_note(window, cx);
        } else if let Some(to) = id.strip_prefix("to:") {
            SendRequest { to: Some(to.to_owned()), ..SendRequest::default() }
        } else if let Some(agent) = id.strip_prefix("agent:") {
            SendRequest { agent: Some(agent.to_owned()), ..SendRequest::default() }
        } else if id == "github" {
            if let Err(e) = self.open_publish(window, cx) {
                self.review_error = Some(format!("Couldn't post: {e}"));
            }
            return cx.notify();
        } else {
            return;
        };
        if let Err(e) = self.send(request, window, cx) {
            self.review_error = Some(format!("Couldn't send: {e}"));
        }
        cx.notify();
    }

    /// `diff.send`: the default target, or the `to` session or `agent` the args name, with an optional `note`.
    fn send_from(&mut self, args: &Value, window: &mut Window, cx: &mut Context<Self>) -> Result<(), String> {
        match args["open"].as_str() {
            Some("menu") => {
                self.send_menu = self.send_count() > 0 && !self.sending;
                self.menu_list = ui::MenuList::default();
                cx.notify();
                return if self.send_menu { Ok(()) } else { Err("nothing to send: write a comment, or wait for an agent's review".into()) };
            }
            Some("note") => {
                if self.send_count() == 0 {
                    return Err("nothing to send: write a comment, or wait for an agent's review".into());
                }
                self.open_note(window, cx);
                return Ok(());
            }
            Some("github") => return self.open_publish(window, cx),
            Some(other) => return Err(format!("diff.send open is menu, note or github, not {other:?}")),
            None => {}
        }
        let text = |key: &str| args[key].as_str().filter(|v| !v.trim().is_empty()).map(str::to_owned);
        self.send(SendRequest { note: text("note"), to: text("to"), agent: text("agent") }, window, cx)
    }

    /// Opens or closes the Overview page. A file row or a comment picked on it closes it again.
    fn set_overview(&mut self, open: bool, cx: &mut Context<Self>) {
        self.overview = open;
        self.overview_settled = true;
        cx.notify();
    }

    /// Leaves the Overview for an agent comment: the walk starts on its card, or, with no card for it (another comparison, a file not in the diff), its file opens.
    fn jump_to_comment(&mut self, id: &str, cx: &mut Context<Self>) {
        self.overview = false;
        self.overview_settled = true;
        if let Some(at) = self.cards.iter().position(|c| c.comment.id == id) {
            self.walk = Some(at);
            self.focus_walk(cx);
            return;
        }
        let path = self.reviews.as_ref().and_then(|r| r.open.iter().flat_map(|r| &r.comments).find(|c| c.id == id)).and_then(|c| c.path.clone());
        match path.and_then(|p| self.files().iter().position(|f| f.path == p)) {
            Some(file) => self.reveal(file, cx),
            None => cx.notify(),
        }
    }

    /// Leaves the Overview for a draft drawn in the diff.
    fn jump_to_draft(&mut self, ix: usize, cx: &mut Context<Self>) {
        self.overview = false;
        self.overview_settled = true;
        if let Some(at) = self.items.iter().position(|i| matches!(i, Item::Draft(_, d) if *d == ix)) {
            self.cursor = Some(self.items[at].file());
            self.scroll_to_item(self.lead_in(at));
        }
        cx.notify();
    }

    /// Runs a `diff.*` command on this view, as a key or `ktrlr do` asked.
    pub fn act(&mut self, name: &str, args: &Value, window: &mut Window, cx: &mut Context<Self>) -> Result<Value, String> {
        // A new target starts the pane itself, so that it does not read the old one first.
        if name != "diff.target" {
            self.start(cx);
        }
        match name {
            "diff.next_file" => self.step_file(1, cx),
            "diff.prev_file" => self.step_file(-1, cx),
            // While a walk is on, n goes to the next comment, as in Hive.
            "diff.next_hunk" if self.walk.is_some() => self.step_walk(1, cx),
            "diff.next_hunk" => self.step_hunk(1, cx),
            "diff.prev_hunk" => self.step_hunk(-1, cx),
            "diff.prev_commit" => self.step_commit(-1, cx),
            "diff.next_commit" => self.step_commit(1, cx),
            "diff.isolate" => self.toggle_isolate(cx),
            // While a walk is on, r replies to its comment, as in Hive.
            "diff.overview" if self.walk.is_some() => return self.act("diff.reply", args, window, cx),
            "diff.overview" => self.set_overview(!self.overview, cx),
            "diff.reply" => {
                let parent = match args["comment"].as_str() {
                    Some(id) => id.to_owned(),
                    None => self.walk.and_then(|at| self.cards.get(at)).map(|c| c.comment.id.clone()).ok_or("diff.reply answers the walk's comment: start a walk with diff.walk, or give comment")?,
                };
                self.reply_to(&parent, window, cx)?;
                self.submit_text(args, window, cx)?;
            }
            "diff.comment" => self.comment_here(args, window, cx)?,
            "diff.note" => self.note_here(args, window, cx)?,
            "diff.send" => self.send_from(args, window, cx)?,
            "diff.walk" => self.start_walk(cx)?,
            "diff.next_comment" => self.step_walk(1, cx),
            "diff.prev_comment" => self.step_walk(-1, cx),
            "diff.stop_walk" if self.overview => self.set_overview(false, cx),
            "diff.stop_walk" => self.stop_walk(cx),
            "diff.dismiss" => {
                let Some(card) = self.walk.and_then(|at| self.cards.get(at)) else { return Err("diff.dismiss acts on the walk's comment: start one with diff.walk".into()) };
                let id = card.comment.id.clone();
                self.dismiss(Dismiss::Comment(id), cx);
                if self.walk.is_some() {
                    self.focus_walk(cx);
                }
            }
            "diff.fold" => {
                if let Some(file) = self.key_file() {
                    self.toggle_fold(file, cx);
                }
            }
            "diff.rail" => {
                self.rail.toggle();
                cx.notify();
            }
            "diff.split" => self.toggle_split(cx),
            "diff.wrap" => self.toggle_wrap(cx),
            "diff.viewed" => {
                let file = self.key_file().ok_or("the diff has no files")?;
                self.toggle_viewed(file, cx)?;
            }
            "diff.hide_viewed" => self.toggle_hide_viewed(cx),
            "diff.search" => {
                let query = args["query"].as_str().map(str::to_owned);
                let step = args["step"].as_i64();
                if let Some(query) = &query {
                    self.search.update(cx, |s, cx| s.set_value(query.clone(), window, cx));
                    self.set_query(query.clone(), cx);
                }
                if let Some(by) = step.filter(|b| *b != 0) {
                    self.step_match(by.signum() as isize, cx);
                }
                if query.is_none() && step.is_none() {
                    self.search.update(cx, |s, cx| s.focus(window, cx));
                }
            }
            "diff.target" => {
                let base = match args["base"].as_str() {
                    Some(name) => Base::from_name(name).ok_or_else(|| format!("diff.target base is one of {}, not {name:?}", Base::ALL.map(Base::name).join(", ")))?,
                    None => Base::Branch,
                };
                let text = |key: &str| args[key].as_str().filter(|v| !v.is_empty()).map(str::to_owned);
                if base == Base::Turn && (text("before").is_none() || text("after").is_none()) {
                    return Err("diff.target base turn takes before and after, the snapshots a conversation's turn names".into());
                }
                let turn = |key: &str| text(key).filter(|_| base == Base::Turn);
                self.set_target(
                    Target {
                        base,
                        against: text("against").filter(|_| matches!(base, Base::Branch | Base::Commit)),
                        commit: text("commit").filter(|_| base == Base::Commit),
                        before: turn("before"),
                        after: turn("after"),
                    },
                    cx,
                );
                self.start(cx);
                if let Some(path) = text("path") {
                    self.reveal_path(path, cx);
                }
            }
            other => return Err(format!("no diff command {other:?}")),
        }
        Ok(
            json!({ "target": self.target, "commit": self.commit_at().map(|at| at + 1), "commits": self.commits.len(), "isolate": self.isolate, "split": self.split, "wrap": self.wrap_drawn, "file": self.key_file().and_then(|f| self.path_of(f)), "matches": self.matches.len(), "match": self.current.map(|i| i + 1), "viewed": self.viewed_paths().len(), "hide_viewed": self.hide_viewed, "walk": self.walk.map(|at| at + 1), "comments": self.cards.len(), "composer": self.composer.as_ref().map(|c| c.purpose.name()), "draft": self.drafts.len(), "sending": self.sending, "overview": self.overview, "send_menu": self.send_menu, "note_box": self.note.is_some(), "publish_box": self.publish.is_some(), "sent": self.last_sent }),
        )
    }

    fn markdown(&self, key: &str) -> AnyElement {
        self.markdown_sized(key, 13.0)
    }

    fn markdown_sized(&self, key: &str, size: f32) -> AnyElement {
        match self.markdown.get(key) {
            Some(text) => div()
                .w_full()
                .min_w_0()
                .text_size(z(size))
                .child(crate::markdown::Body::new(format!("diff-md-{key}"), text.clone()).from_machine(crate::address::machine(&self.session).map(str::to_owned)))
                .into_any_element(),
            None => div().into_any_element(),
        }
    }

    /// The row above the files that opens the Overview, as in Hive: selected while the Overview shows, with how many agent comments wait.
    fn overview_row(&self, cx: &mut Context<Self>) -> Stateful<Div> {
        let waiting = self.reviews.as_ref().map_or(0, |r| r.open.iter().map(|r| r.open_comments().count()).sum::<usize>());
        let row = div()
            .id("diff-overview-row")
            .debug_selector(|| "diff-overview-row".to_owned())
            .flex()
            .flex_none()
            .items_center()
            .gap(z(8.0))
            .h(z(30.0))
            .px(z(14.0))
            .border_b_1()
            .border_color(c("border"))
            .text_size(z(tokens::text::BODY))
            .cursor_pointer()
            .on_click(cx.listener(|this, _, _, cx| this.set_overview(!this.overview, cx)))
            .child(ui::icon(Icon::PullRequest, sidebar_icons::ROW_ICON, c("dim")))
            .child(div().flex_1().min_w_0().truncate().child("Overview"))
            .when(waiting > 0, |d| d.child(ui::count_badge(waiting)));
        if self.overview { ui::quiet_selection(row) } else { row.hover(|s| s.bg(c("row_step"))) }
    }

    /// The commits the Overview describes: the branch's, oldest first as the commit bar counts them, or the one commit on screen.
    /// A comparison of uncommitted work has none.
    fn described_commits(&self) -> Vec<&CommitInfo> {
        let Some(changes) = &self.changes else { return Vec::new() };
        match changes.resolved.base {
            Base::Branch => self.commits.iter().collect(),
            Base::LastCommit => changes.commits.first().into_iter().collect(),
            Base::Commit => changes.resolved.commit.as_ref().and_then(|id| changes.commits.iter().find(|c| &c.id == id)).into_iter().collect(),
            Base::Uncommitted | Base::Staged | Base::Unstaged | Base::Turn => Vec::new(),
        }
    }

    /// What the branch is compared against, by its short name.
    fn against(&self) -> String {
        self.changes.as_ref().map(|c| c.resolved.against.as_deref().map(short_ref).filter(|a| !a.is_empty()).unwrap_or_else(|| c.default_branch.clone())).unwrap_or_default()
    }

    /// A person's mark on a card: a user in a chip circle.
    fn you_mark(size: f32) -> AnyElement {
        div().flex().flex_none().items_center().justify_center().size(z(size + 4.0)).rounded_full().bg(c("chip")).child(ui::icon(Icon::User, size - 2.0, c("chip_foreground"))).into_any_element()
    }

    /// The text area of the open comment box with its Cancel and Save buttons.
    fn composer_body(&self, cx: &mut Context<Self>) -> AnyElement {
        let Some(composer) = &self.composer else { return div().into_any_element() };
        let reply = matches!(composer.purpose, Purpose::Reply { .. });
        let keys = if cfg!(target_os = "macos") { "Cmd+Enter" } else { "Ctrl+Enter" };
        let drawn = self.composer_drawn.clone();
        div()
            .relative()
            .flex()
            .flex_col()
            .gap(z(8.0))
            .child(canvas(move |bounds, _, _| drawn.set(Some(bounds)), |_, _, _, _| {}).absolute().size_full())
            // The text area takes focus on mouse-down, and then the press bubbles to the diff body,
            // which takes it back for its keys: the box must keep the press to itself.
            .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
            .child(ui::text_area(&composer.input, format!("{keys} to save, Esc to cancel")).debug_selector(|| "diff-composer-input".into()))
            .when_some(composer.error.clone(), |d, e| d.child(div().text_size(z(tokens::text::BODY)).text_color(ui::danger()).child(e)))
            .child(
                div()
                    .debug_selector(|| "diff-composer-actions".into())
                    .flex()
                    .justify_end()
                    .gap(z(8.0))
                    .child(ui::Button::new("diff-composer-cancel", "Cancel", ui::ButtonKind::Secondary).on_click(cx.listener(|this, _, window, cx| this.close_composer(window, cx))))
                    .child(
                        ui::Button::new("diff-composer-save", if reply { "Reply" } else { "Save" }, ui::ButtonKind::Primary)
                            .kbd(keys)
                            .disabled(composer.busy)
                            .on_click(cx.listener(|this, _, window, cx| this.save_composer(window, cx))),
                    ),
            )
            .into_any_element()
    }

    /// The box of a new lines, file or review comment, as a card.
    fn composer_card(&self, lines: impl Into<SharedString>, cx: &mut Context<Self>) -> Div {
        let head = CardHead { id: "diff-composer".into(), author: "You".into(), mark: Self::you_mark(14.0), severity: None, lines: lines.into(), outdated: self.composer_outdated(), focused: true };
        div().w_full().child(card::card(head, self.composer_body(cx), Vec::new()))
    }

    /// The label of a box whose place is gone: it stands above the body, so it names the file.
    fn adrift_label(&self) -> SharedString {
        match self.composer.as_ref().map(|c| &c.purpose) {
            Some(Purpose::Lines { path, .. }) => format!("{path} {}", self.composer_label()).into(),
            Some(Purpose::File { path, .. }) => path.clone().into(),
            Some(Purpose::Reply { .. }) => "reply".into(),
            _ => "comment".into(),
        }
    }

    /// The label of the open lines or file box: where it points.
    fn composer_label(&self) -> SharedString {
        match self.composer.as_ref().map(|c| &c.purpose) {
            Some(Purpose::Lines { side, start, end, .. }) => data::span_label((*side, *start), (*side, *end)).into(),
            _ => "file".into(),
        }
    }

    fn edit_buttons(&self, id: &str, cx: &mut Context<Self>) -> [AnyElement; 2] {
        let tip = |text: &'static str| move |_: &mut Window, cx: &mut App| -> AnyView { cx.new(|_| ui::Tip(text.into())).into() };
        let (edit_id, delete_id) = (id.to_owned(), id.to_owned());
        [
            ui::icon_button(SharedString::from(format!("{id}-edit")), Icon::Pencil, false)
                .tooltip(tip("Edit"))
                .on_click(cx.listener(move |this, _, window, cx| {
                    this.edit_draft(&edit_id, window, cx).ok();
                }))
                .into_any_element(),
            ui::icon_button(SharedString::from(format!("{id}-delete")), Icon::Trash, false)
                .tooltip(tip("Delete"))
                .on_click(cx.listener(move |this, _, _, cx| this.delete_draft(delete_id.clone(), cx)))
                .into_any_element(),
        ]
    }

    /// Whether the open box edits this draft comment.
    fn editing(&self, id: &str) -> bool {
        matches!(self.composer.as_ref().map(|c| &c.purpose), Some(Purpose::Edit { id: edit }) if edit == id)
    }

    /// A person's draft comment: in place under its rows, or in the Overview (`with_path`, which says the file too).
    fn draft_card(&self, ix: usize, with_path: bool, cx: &mut Context<Self>) -> Div {
        let Some(comment) = self.drafts.get(ix) else { return div() };
        let where_ = match (&comment.path, with_path) {
            (Some(path), true) => format!("{path} {}", comment.lines_label()),
            _ => comment.lines_label(),
        };
        let outdated = comment.kind == CommentKind::Lines
            && self.place(self.files().iter().position(|f| Some(&f.path) == comment.path.as_ref()).unwrap_or(usize::MAX), comment).is_some_and(|(_, outdated)| outdated);
        let head = CardHead {
            id: SharedString::from(format!("draft-{}", comment.id)),
            author: "You".into(),
            mark: Self::you_mark(14.0),
            severity: None,
            lines: where_.into(),
            outdated,
            focused: self.editing(&comment.id),
        };
        let body = if self.editing(&comment.id) { self.composer_body(cx) } else { self.markdown(&draft_key(comment)) };
        let actions: Vec<AnyElement> = if self.editing(&comment.id) { Vec::new() } else { self.edit_buttons(&comment.id, cx).into() };
        div().w_full().child(card::card(head, body, actions))
    }

    /// A reply of the person's under an agent comment: a small row with its edit and delete.
    fn reply_row(&self, ix: usize, cx: &mut Context<Self>) -> AnyElement {
        let Some(comment) = self.drafts.get(ix) else { return div().into_any_element() };
        if self.editing(&comment.id) {
            return div().child(self.composer_body(cx)).into_any_element();
        }
        div()
            .id(SharedString::from(format!("reply-{}", comment.id)))
            .debug_selector({
                let id = comment.id.clone();
                move || format!("diff-reply-{id}")
            })
            .flex()
            .items_start()
            .gap(z(8.0))
            .child(div().pt(z(2.0)).child(Self::you_mark(14.0)))
            .child(div().flex_1().min_w_0().pt(z(3.0)).child(self.markdown_sized(&draft_key(comment), 12.5)))
            .children(self.edit_buttons(&comment.id, cx))
            .into_any_element()
    }

    /// An answer in a thread that went out or came from the agent: its author and its text, which no one edits any more.
    fn thread_row(&self, reply: &data::Reply) -> AnyElement {
        let (mark, name) = if reply.by_agent() {
            (card::agent_mark(&reply.agent), if reply.author.is_empty() { reply.agent.clone() } else { reply.author.clone() })
        } else {
            (Self::you_mark(14.0), "You".to_owned())
        };
        div()
            .id(SharedString::from(format!("thread-{}", reply.comment.id)))
            .debug_selector({
                let id = reply.comment.id.clone();
                move || format!("diff-thread-{id}")
            })
            .flex()
            .items_start()
            .gap(z(8.0))
            .child(div().pt(z(2.0)).child(mark))
            .child(
                div()
                    .flex()
                    .flex_col()
                    .flex_1()
                    .min_w_0()
                    .gap(z(2.0))
                    .child(div().text_size(z(tokens::text::BODY)).font_weight(FontWeight::MEDIUM).text_color(c("muted")).child(name))
                    .child(self.markdown_sized(&format!("rp:{}", reply.comment.id), 12.5)),
            )
            .into_any_element()
    }

    /// An agent comment's card, under the row it ends on: its text, the person's replies and a way to add one.
    fn agent_card(&self, ix: usize, cx: &mut Context<Self>) -> Div {
        let Some(info) = self.cards.get(ix) else { return div() };
        let id = info.comment.id.clone();
        let head = CardHead {
            id: SharedString::from(id.clone()),
            author: info.author.clone().into(),
            mark: card::agent_mark(&info.agent),
            severity: Some(info.comment.severity.unwrap_or_default()),
            lines: info.comment.lines_label().into(),
            outdated: info.outdated,
            focused: self.walk == Some(ix),
        };
        let replies: Vec<usize> = (0..self.drafts.len()).filter(|&i| self.drafts[i].parent.as_deref() == Some(id.as_str())).collect();
        let replying = matches!(self.composer.as_ref().map(|c| &c.purpose), Some(Purpose::Reply { parent }) if *parent == id);
        let thread: Vec<&data::Reply> = self.reviews.iter().flat_map(|r| &r.replies).filter(|r| r.comment.parent.as_deref() == Some(id.as_str())).collect();
        let reply_label = if replies.is_empty() && thread.is_empty() { "Reply with context for the agent" } else { "Add to the thread" };
        let reply_to = id.clone();
        let reply = div().flex().child(
            div()
                .id(SharedString::from(format!("{id}-reply")))
                .flex()
                .items_center()
                .h(z(24.0))
                .px(z(6.0))
                .rounded(z(tokens::radius::MD))
                .cursor_pointer()
                .text_size(z(tokens::text::BODY))
                .text_color(c("muted"))
                .hover(|s| s.bg(c("hover")).text_color(c("foreground")))
                .on_click(cx.listener(move |this, _, window, cx| {
                    this.reply_to(&reply_to, window, cx).ok();
                }))
                .child(reply_label),
        );
        let body = div()
            .flex()
            .flex_col()
            .gap(z(8.0))
            .child(self.markdown(&info.comment.id))
            .children(thread.into_iter().map(|reply| self.thread_row(reply)))
            .children(replies.into_iter().map(|i| self.reply_row(i, cx)))
            .child(if replying { self.composer_body(cx) } else { reply.into_any_element() });
        let dismiss = card::dismiss_button(SharedString::from(format!("{id}-dismiss")), cx.listener(move |this, _, _, cx| this.dismiss(Dismiss::Comment(id.clone()), cx)));
        div().w_full().child(card::card(head, body.into_any_element(), vec![dismiss]))
    }

    /// The walk's bar: where it is, what the comment is, and its keys. It floats over the stream's bottom edge, so it moves nothing.
    fn walk_bar(&self, at: usize, cx: &mut Context<Self>) -> Div {
        let Some(info) = self.cards.get(at) else { return div() };
        let file = info.comment.path.as_deref().map(|p| p.rsplit('/').next().unwrap_or(p)).unwrap_or_default();
        let key = |keys: &'static str| crate::ui::button::kbd(keys, c("muted"), c("chip"));
        let text_button = |id: &'static str, label: &'static str, keys: &'static str| {
            div()
                .id(id)
                .flex()
                .flex_none()
                .items_center()
                .gap(z(5.0))
                .h(z(24.0))
                .px(z(8.0))
                .rounded(z(tokens::radius::MD))
                .cursor_pointer()
                .text_size(z(tokens::text::BODY))
                .hover(|s| s.bg(c("hover")))
                .child(label)
                .child(key(keys))
        };
        div().absolute().bottom(z(14.0)).left_0().right_0().flex().justify_center().child(
            div()
                .id("diff-walk-bar")
                .debug_selector(|| "diff-walk-bar".to_owned())
                .flex()
                .items_center()
                .gap(z(10.0))
                .max_w_full()
                .py(z(5.0))
                .pl(z(12.0))
                .pr(z(6.0))
                .rounded(z(tokens::radius::LG))
                .border_1()
                .border_color(c("border"))
                .bg(c("raised"))
                .text_size(z(tokens::text::BODY))
                .child(div().flex_none().text_color(c("dim")).child(format!("Comment {} of {}", at + 1, self.cards.len())))
                .child(div().flex().flex_none().items_center().gap(z(5.0)).font_weight(FontWeight::MEDIUM).child(card::agent_mark(&info.agent)).child(info.author.clone()))
                .child(div().min_w_0().truncate().font_family(mono()).text_size(z(tokens::text::DETAIL)).text_color(c("dim")).child(format!("{file} {}", info.comment.lines_label())))
                .child(
                    ui::icon_button("diff-walk-prev", Icon::ChevronLeft, false)
                        .tooltip(|_, cx| cx.new(|_| ui::Tip("Previous comment (p)".into())).into())
                        .on_click(cx.listener(|this, _, _, cx| this.step_walk(-1, cx))),
                )
                .child(
                    ui::icon_button("diff-walk-next", Icon::ChevronRight, false)
                        .tooltip(|_, cx| cx.new(|_| ui::Tip("Next comment (n)".into())).into())
                        .on_click(cx.listener(|this, _, _, cx| this.step_walk(1, cx))),
                )
                .child(text_button("diff-walk-dismiss", "Dismiss", "d").on_click(cx.listener(|this, _, _, cx| {
                    let Some(id) = this.walk.and_then(|at| this.cards.get(at)).map(|c| c.comment.id.clone()) else { return };
                    this.dismiss(Dismiss::Comment(id), cx);
                    if this.walk.is_some() {
                        this.focus_walk(cx);
                    }
                })))
                .child(text_button("diff-walk-stop", "Stop", "esc").on_click(cx.listener(|this, _, _, cx| this.stop_walk(cx)))),
        )
    }

    fn render_item(&mut self, ix: usize, _: &mut Window, cx: &mut Context<Self>) -> AnyElement {
        let flow = Flow { wrap: self.wrap_drawn, offset: self.hscroll };
        let Some(item) = self.items.get(ix).cloned() else { return div().into_any_element() };
        let Some(file) = self.files().get(item.file()).cloned() else { return div().into_any_element() };
        let at = item.clone();
        // A list item is as wide as its content unless told otherwise, and row tints must reach the edge.
        div()
            .w_full()
            .when(!flow.wrap, |d| d.on_scroll(cx.listener(|this, event: &ScrollEvent, window, cx| this.scroll_sideways(event, window, cx))))
            .child(match item {
                Item::Header(f) => self.file_header("diff-file", f, &file, cx).into_any_element(),
                Item::Gap(_) => div().h(z(12.0)).into_any_element(),
                Item::Note(_, note) => note_row(&note).into_any_element(),
                Item::Card(_, card) => self.agent_card(card, cx).into_any_element(),
                Item::Draft(_, draft) => self.draft_card(draft, false, cx).into_any_element(),
                Item::Composer(_) => self.composer_card(self.composer_label(), cx).into_any_element(),
                Item::Hunk(_, h) => {
                    let header = self.loaded.get(&file.path).and_then(|d| d.hunks.get(h)).map(|h| h.header.clone()).unwrap_or_default();
                    div()
                        .flex()
                        .items_center()
                        .h(z(24.0))
                        .px(z(12.0))
                        .bg(c("diff_hunk"))
                        .font_family(mono())
                        .text_size(z(tokens::text::DETAIL))
                        .text_color(c("dim"))
                        .child(div().truncate().child(header))
                        .into_any_element()
                }
                Item::Expand(f, gap) => self.expand_row(f, gap, &file, cx).into_any_element(),
                Item::Opened(_, gap, i) => {
                    let Some(opened) = self.expanded.get(&(file.path.clone(), gap)) else { return div().into_any_element() };
                    let Some(row) = opened.rows.get(i) else { return div().into_any_element() };
                    let spans = marked(opened.spans.get(i).cloned().unwrap_or_default(), &self.marks_of(ix, 0));
                    if self.split {
                        let texts = [Column::Old, Column::New].map(|column| Some(self.text_hook(ix, &at, column, &row.text, cx)));
                        split_row(Some((row, spans.clone())), Some((row, spans)), [None, None], texts, flow)
                    } else {
                        diff_row(row, spans, None, Some(self.text_hook(ix, &at, Column::Unified, &row.text, cx)), flow)
                    }
                    .into_any_element()
                }
                Item::Row(_, h, r) => {
                    let Some(row) = self.loaded.get(&file.path).and_then(|d| d.hunks.get(h)).and_then(|h| h.rows.get(r)) else { return div().into_any_element() };
                    let rows = &self.loaded[&file.path].hunks[h].rows;
                    let text = self.text_hook(ix, &at, Column::Unified, &row.text, cx);
                    diff_row(row, marked(self.row_spans(&file.path, h, r), &self.marks_of(ix, 0)), Some(self.row_hook(&file.path, h, rows, r, cx)), Some(text), flow).into_any_element()
                }
                Item::Pair(_, h, old, new) => {
                    let rows = self.loaded.get(&file.path).and_then(|d| d.hunks.get(h)).map(|h| &h.rows);
                    // A row on both sides was searched once, as side 0.
                    let side = |r: Option<usize>, s: u8| r.and_then(|r| Some((rows?.get(r)?, marked(self.row_spans(&file.path, h, r), &self.marks_of(ix, if old == new { 0 } else { s })))));
                    let mut hook = |r: Option<usize>| r.and_then(|r| Some(self.row_hook(&file.path, h, rows.filter(|rows| r < rows.len())?, r, cx)));
                    let hooks = [hook(old), hook(new)];
                    let texts = [(old, Column::Old), (new, Column::New)].map(|(r, column)| {
                        let row = rows?.get(r?)?;
                        Some(self.text_hook(ix, &at, column, &row.text, cx))
                    });
                    split_row(side(old, 0), side(new, 1), hooks, texts, flow).into_any_element()
                }
            })
            .into_any_element()
    }

    /// What a row does with the pointer: a button down on its line numbers starts a selection (with Cmd, or Ctrl off macOS,
    /// it opens the file there in the editor instead), and moving over it with the button down extends one.
    fn row_hook(&self, path: &str, h: usize, rows: &[Row], r: usize, cx: &mut Context<Self>) -> RowHook {
        let coord = row_coord(&rows[r]);
        let line = editor_line(rows, r);
        let view = cx.entity().downgrade();
        let thread = self.share.as_ref().and_then(|_| self.thread_tint(path, h, r));
        // The file is on the host's machine, not this one.
        let guest = self.is_guest();
        let down: Rc<dyn Fn(&MouseDownEvent, &mut Window, &mut App)> = {
            let (view, path) = (view.clone(), path.to_owned());
            Rc::new(move |event, window, cx| {
                let edit = event.modifiers.secondary(cx) && !guest;
                view.update(cx, |this, cx| if edit { this.open_in_editor(&path, Some(line), cx) } else { this.drag_start(&path, coord, window, cx) }).ok();
            })
        };
        let over: Rc<dyn Fn(&mut App)> = {
            let path = path.to_owned();
            Rc::new(move |cx| {
                view.update(cx, |this, cx| this.drag_over(&path, coord, cx)).ok();
            })
        };
        RowHook { down, over, selected: self.selection.as_ref().is_some_and(|s| s.covers(path, coord)), thread }
    }

    fn row_spans(&self, path: &str, h: usize, r: usize) -> Vec<(std::ops::Range<usize>, HighlightStyle)> {
        self.spans.get(path).and_then(|(_, s)| s.as_ref()).and_then(|s| s.get(h)?.get(r)).cloned().unwrap_or_default()
    }

    /// A file's header in the stream (`diff-file`), and the same header stuck to the top (`diff-sticky`).
    fn file_header(&self, key: &'static str, f: usize, file: &ChangedFile, cx: &mut Context<Self>) -> Stateful<Div> {
        let open = !self.folded.contains(&file.path);
        div()
            .id((key, f))
            .debug_selector(move || format!("{key}-{f}"))
            .flex()
            .items_center()
            .gap(z(8.0))
            .h(z(HEADER))
            .px(z(10.0))
            .bg(c("raised"))
            .border_b_1()
            .border_color(c("border"))
            .cursor_pointer()
            .on_click(cx.listener(move |this, _, _, cx| this.toggle_fold(f, cx)))
            .on_mouse_down(
                MouseButton::Right,
                cx.listener(move |this, event: &MouseDownEvent, _, cx| {
                    cx.stop_propagation();
                    this.open_file_menu(f, ui::MenuAt::Pointer(event.position), cx);
                }),
            )
            .child(ui::icon(if open { Icon::ChevronDown } else { Icon::ChevronRight }, 12.0, c("dim")))
            .child(
                div().flex_none().w(z(12.0)).text_center().font_family(mono()).font_weight(FontWeight::SEMIBOLD).text_size(z(tokens::text::BODY)).text_color(status_color(file)).child(file.letter()),
            )
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .truncate()
                    .font_family(mono())
                    .text_size(z(tokens::text::BODY))
                    .when_some(file.old_path.clone(), |d, old| d.child(span_dim(format!("{old} \u{2192} "))))
                    .child(file.path.clone()),
            )
            .child(counts(file, 12.0))
            .when(self.share.is_none(), |d| d.child(self.file_comment_button(key, f, file, cx)))
            .when(!self.is_guest(), |d| d.child(self.edit_button(f, file, cx)))
            .when(self.share.is_none(), |d| d.child(self.file_menu_button(key, f, cx)))
            .when(!self.is_guest(), |d| d.child(self.viewed_box(f, &file.path, cx)))
    }

    /// Comment on the whole file: the same box as a line comment, drawn under the header.
    fn file_comment_button(&self, key: &'static str, f: usize, file: &ChangedFile, cx: &mut Context<Self>) -> Stateful<Div> {
        let path = file.path.clone();
        let button = div()
            .id((SharedString::from(format!("{key}-comment")), f))
            .debug_selector(move || format!("{key}-comment-{f}"))
            .flex_none()
            .tooltip(|_, cx| cx.new(|_| ui::Tip("Comment on this file (Shift+C)".into())).into())
            .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
            .on_click(cx.listener(move |this, _, window, cx| {
                cx.stop_propagation();
                this.comment_on_file(&path, window, cx);
            }))
            .child(ui::icon_button((SharedString::from(format!("{key}-comment-icon")), f), Icon::Chat, false));
        button
    }

    /// ⋮: the file's menu, hung from the button. Right-click on the header opens the same menu at the pointer.
    fn file_menu_button(&self, key: &'static str, f: usize, cx: &mut Context<Self>) -> Stateful<Div> {
        let anchor = format!("{key}-menu-{f}");
        let button = div()
            .id((SharedString::from(format!("{key}-menu")), f))
            .debug_selector({
                let anchor = anchor.clone();
                move || anchor.clone()
            })
            .relative()
            .flex_none()
            .tooltip(|_, cx| cx.new(|_| ui::Tip("More actions".into())).into())
            .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
            .on_click(cx.listener({
                let anchor = anchor.clone();
                move |this, event: &ClickEvent, _, cx| {
                    cx.stop_propagation();
                    let at = this.anchors.below(&anchor, event.position());
                    this.open_file_menu(f, at, cx);
                }
            }))
            .child(ui::icon_button((SharedString::from(format!("{key}-menu-icon")), f), Icon::MoreVertical, self.menu_file() == Some(f)))
            .child(self.anchors.track(anchor));
        button
    }

    /// A key press while the Send or file menu is open, unless a field has the keyboard. Answers whether the menu took it.
    fn menu_key(&mut self, keystroke: &Keystroke, window: &mut Window, cx: &mut Context<Self>) -> bool {
        let entries = match self.menu_file() {
            _ if self.typing(window, cx) => return false,
            Some(file) => self.file_menu_entries(file),
            None if self.send_menu => self.send_menu_entries(&self.source.send_targets(&self.session)),
            None => return false,
        };
        match self.menu_list.handle_key(keystroke, &entries) {
            ui::MenuKey::Pick(id) if self.file_menu.is_some() => self.pick_file_menu(&id, window, cx),
            ui::MenuKey::Pick(id) => self.pick_send(&id, window, cx),
            ui::MenuKey::Dismiss => (self.send_menu, self.file_menu) = (false, None),
            ui::MenuKey::Handled => {}
            ui::MenuKey::Ignored => return false,
        }
        cx.notify();
        true
    }

    fn open_file_menu(&mut self, f: usize, at: ui::MenuAt, cx: &mut Context<Self>) {
        let Some(path) = self.path_of(f).map(str::to_owned) else { return };
        self.send_menu = false;
        self.menu_list = ui::MenuList::default();
        self.file_menu = Some(FileMenu { path, at });
        cx.notify();
    }

    /// Where the open file menu's file is in the change list now.
    fn menu_file(&self) -> Option<usize> {
        let menu = self.file_menu.as_ref()?;
        self.files().iter().position(|f| f.path == menu.path)
    }

    fn comment_on_file(&mut self, path: &str, window: &mut Window, cx: &mut Context<Self>) {
        if let Err(error) = self.open_file_note(path, window, cx) {
            cx.emit(DiffEvent::Toast(json!({ "title": "Couldn't comment on the file", "body": error, "level": "error" })));
        }
    }

    fn file_menu_entries(&self, f: usize) -> Vec<ui::MenuEntry> {
        let Some(file) = self.files().get(f) else { return Vec::new() };
        let edit = if file.status == "deleted" {
            ui::MenuEntry::disabled("Open in editor", Some(Icon::Pencil), "This change deletes the file: there is nothing to open")
        } else {
            ui::MenuEntry::item("edit", "Open in editor", Some(Icon::Pencil), false)
        };
        let viewed = if self.loaded.get(&file.path).is_some_and(|d| !d.version.is_empty()) {
            ui::MenuEntry::item("viewed", "Viewed", Some(Icon::Check), self.is_viewed(&file.path))
        } else {
            ui::MenuEntry::disabled("Viewed", Some(Icon::Check), "The file's diff is not read yet")
        };
        let mut entries = vec![
            ui::MenuEntry::item("comment", "Comment on file", Some(Icon::Chat), false).hint("Shift+C"),
            edit,
            viewed,
            ui::MenuEntry::Separator,
            ui::MenuEntry::item("copy-name", "Copy file name", Some(Icon::Copy), false),
            ui::MenuEntry::item("copy-relative-path", "Copy relative path", Some(Icon::Copy), false),
        ];
        // Where the host keeps its checkout is not a guest's to see.
        if !self.is_guest() {
            entries.push(match self.changes.as_ref().and_then(|changes| changes.path_text(&file.path)) {
                Some(_) => ui::MenuEntry::item("copy-path", "Copy path", Some(Icon::Copy), false),
                None => ui::MenuEntry::disabled("Copy path", Some(Icon::Copy), "Update ktrlr on the session's machine to copy the absolute path"),
            });
        }
        entries
    }

    fn copy(&self, text: String, title: &str, cx: &mut Context<Self>) {
        cx.write_to_clipboard(ClipboardItem::new_string(text));
        cx.emit(DiffEvent::Toast(json!({ "title": title, "body": "", "level": "info" })));
    }

    fn pick_file_menu(&mut self, id: &str, window: &mut Window, cx: &mut Context<Self>) {
        let file = self.menu_file();
        let (Some(FileMenu { path, .. }), Some(file)) = (self.file_menu.take(), file) else { return };
        match id {
            "comment" => self.comment_on_file(&path, window, cx),
            "edit" => self.open_in_editor(&path, None, cx),
            "viewed" => _ = self.toggle_viewed(file, cx),
            "copy-name" => self.copy(path.rsplit('/').next().unwrap_or(&path).to_owned(), "Copied the file name", cx),
            "copy-relative-path" => self.copy(path, "Copied the relative path", cx),
            "copy-path" => {
                if let Some(text) = self.changes.as_ref().filter(|_| !self.is_guest()).and_then(|changes| changes.path_text(&path)) {
                    self.copy(text, "Copied the path", cx);
                }
            }
            _ => {}
        }
        cx.notify();
    }

    /// Opens the file in the person's editor (`file.edit`). A deleted file has nothing to open, so the button fades.
    fn edit_button(&self, f: usize, file: &ChangedFile, cx: &mut Context<Self>) -> Stateful<Div> {
        let deleted = file.status == "deleted";
        let path = file.path.clone();
        let tip = if deleted {
            "This change deletes the file: there is nothing to open"
        } else if cfg!(target_os = "macos") {
            "Open in editor (Cmd-click a line number to open at that line)"
        } else {
            "Open in editor (Ctrl-click a line number to open at that line)"
        };
        div()
            .id(("diff-edit", f))
            .debug_selector(move || format!("diff-edit-{f}"))
            .flex_none()
            .when(deleted, |d| d.opacity(tokens::fade::INACTIVE))
            .tooltip(move |_, cx| cx.new(|_| ui::Tip(tip.into())).into())
            .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
            .on_click(cx.listener(move |this, _, _, cx| {
                cx.stop_propagation();
                if !deleted {
                    this.open_in_editor(&path, None, cx);
                }
            }))
            .child(ui::icon_button(("diff-edit-icon", f), Icon::Pencil, false))
    }

    fn open_in_editor(&mut self, path: &str, line: Option<u32>, cx: &mut Context<Self>) {
        let mut args = json!({ "session": self.session, "path": path });
        if let Some(line) = line {
            args["line"] = json!(line);
        }
        cx.emit(DiffEvent::Run("file.edit", args));
    }

    /// The header's Viewed check. A file not read yet has no version to mark, so the check fades.
    fn viewed_box(&self, f: usize, path: &str, cx: &mut Context<Self>) -> Stateful<Div> {
        let ready = self.loaded.get(path).is_some_and(|d| !d.version.is_empty());
        div()
            .id(("diff-viewed", f))
            .debug_selector(move || format!("diff-viewed-{f}"))
            .flex()
            .flex_none()
            .items_center()
            .gap(z(6.0))
            .pl(z(6.0))
            .text_size(z(tokens::text::BODY))
            .text_color(c("muted"))
            .when(!ready, |d| d.opacity(tokens::fade::DISABLED))
            .when(ready, |d| d.cursor_pointer().hover(|s| s.text_color(c("foreground"))))
            .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
            .on_click(cx.listener(move |this, _, _, cx| {
                cx.stop_propagation();
                this.toggle_viewed(f, cx).ok();
            }))
            .child(ui::filter::checkbox(self.is_viewed(path)))
            .child("Viewed")
    }

    fn expand_row(&self, f: usize, gap: usize, file: &ChangedFile, cx: &mut Context<Self>) -> Stateful<Div> {
        let diff = self.loaded.get(&file.path);
        let lines = diff.and_then(|d| stream::gap_lines(&d.hunks, gap, self.expanded.get(&(file.path.clone(), gap))));
        let last = diff.is_some_and(|d| gap == d.hunks.len());
        let hidden = lines.map_or(0, |(from, to)| to - from + 1);
        let busy = self.opening.iter().any(|(p, g, _)| *p == file.path && *g == gap);
        let control = |name: &'static str, step: Step, icon: Icon, label: String, cx: &mut Context<Self>| {
            div()
                .id((name, f * 10_000 + gap))
                .debug_selector(move || format!("{name}-{f}-{gap}"))
                .flex()
                .items_center()
                .gap(z(8.0))
                .when(!busy, |d| d.cursor_pointer().hover(|s| s.text_color(c("foreground"))).on_click(cx.listener(move |this, _, _, cx| this.expand(f, gap, step, cx))))
                .child(ui::icon(icon, 12.0, c("dim")))
                .child(label)
        };
        let mut controls = Vec::new();
        if last {
            controls.push(control("diff-expand-all", Step::All, Icon::Expand, format!("Show {} more lines", stream::MORE_LINES), cx));
        } else if hidden > 0 && hidden <= stream::MORE_LINES {
            let label = if hidden == 1 { "Show 1 unchanged line".to_owned() } else { format!("Show {hidden} unchanged lines") };
            controls.push(control("diff-expand-all", Step::All, Icon::Expand, label, cx));
        } else if hidden > 0 {
            if gap > 0 {
                controls.push(control("diff-expand-down", Step::Down, Icon::ArrowDown, "Expand down".to_owned(), cx));
            }
            controls.push(control("diff-expand-up", Step::Up, Icon::ArrowUp, "Expand up".to_owned(), cx));
            controls.push(control("diff-expand-all", Step::All, Icon::Expand, format!("Show all {hidden}"), cx));
        }
        div()
            .id(("diff-expand", f * 10_000 + gap))
            .debug_selector(move || format!("diff-expand-{f}-{gap}"))
            .flex()
            .items_center()
            .gap(z(16.0))
            .h(z(24.0))
            .px(z(12.0))
            .bg(c("diff_hunk"))
            .text_size(z(tokens::text::BODY))
            .text_color(c("dim"))
            .when(busy, |d| d.opacity(tokens::fade::INACTIVE))
            .children(controls)
    }

    fn toolbar(&self, cx: &mut Context<Self>) -> Div {
        let files = self.files();
        let (added, removed) = files.iter().fold((0u32, 0u32), |(a, d), f| (a + f.additions, d + f.deletions));
        let fallback = self.changes.as_ref().and_then(|c| c.fallback.clone());
        let split = self.split;
        let wrap = self.wrap_drawn;
        div()
            .flex()
            .flex_none()
            .items_center()
            .gap(z(8.0))
            .h(z(shell::BAR))
            .px(z(10.0))
            .border_b_1()
            .border_color(c("border"))
            .child(ui::icon_button("diff-rail", Icon::Sidebar, !self.rail.hidden()).tooltip(|_, cx| cx.new(|_| ui::Tip("Changed files".into())).into()).on_click(cx.listener(|this, _, _, cx| {
                this.rail.toggle();
                cx.notify();
            })))
            // In a narrow pane the pickers and the search field give way, down to what still reads, so the toggles and Send stay on screen.
            .when(self.share.is_none(), |d| d.child(div().w(z(150.0)).min_w(z(120.0)).child(self.base_picker.clone())).child(div().w(z(240.0)).min_w(z(100.0)).child(self.ref_picker.clone())))
            .when_some(fallback.zip(self.changes.as_ref().map(|c| c.resolved.base)), |d, (why, read)| {
                // The pickers keep what was asked; the chip says what was read instead, and why on hover.
                let why = SharedString::from(why);
                d.child(
                    div()
                        .id("diff-fallback")
                        .flex_none()
                        .child(ui::chip(format!("Showing {}", read.label().to_lowercase()), Some(Icon::Alert), ui::Tone::Neutral))
                        .tooltip(move |_, cx| cx.new(|_| ui::Tip(why.clone())).into()),
                )
            })
            .child(div().flex_1())
            .child(self.search_field())
            .child({
                // It keeps a place while a comparison is read, so a step does not move the search field.
                let counts = div().flex().flex_none().justify_end().min_w(z(76.0));
                counts.when(self.changes.is_some(), |d| {
                    d.gap(z(6.0))
                        .font_family(mono())
                        .text_size(z(tokens::text::BODY))
                        .child(div().text_color(c(FileChange::Added.count_token(added))).child(format!("+{added}")))
                        .child(div().text_color(c(FileChange::Deleted.count_token(removed))).child(format!("-{removed}")))
                })
            })
            .when(self.share.is_none(), |d| d.child(self.commits_toggle(cx)))
            .child(
                ui::icon_button("diff-wrap", Icon::Wrap, wrap)
                    .debug_selector(|| "diff-wrap".to_owned())
                    .tooltip(move |_, cx| cx.new(|_| ui::Tip(format!("Wrap lines ({})", crate::keys::shortcut_label(WRAP_SHORTCUT)).into())).into())
                    .on_click(cx.listener(|this, _, _, cx| this.toggle_wrap(cx))),
            )
            .child(
                ui::icon_button("diff-split", Icon::Columns, self.split)
                    .debug_selector(|| "diff-split".to_owned())
                    .tooltip(move |_, cx| cx.new(|_| ui::Tip(if split { "Side by side: show one column" } else { "One column: show side by side" }.into())).into())
                    .on_click(cx.listener(|this, _, _, cx| this.toggle_split(cx))),
            )
            .child(match &self.share {
                Some(share) => share.threads.update(cx, |threads, cx| threads.controls(cx)),
                None => self.send_control(cx).into_any_element(),
            })
    }

    /// Send, split as Hive's: the pill sends to the agent, the chevron opens the other ways. It fades and says why when nothing can go.
    fn send_control(&self, cx: &mut Context<Self>) -> Div {
        let targets = self.source.send_targets(&self.session);
        let count = self.send_count();
        let blocker = self.send_blocker(&targets);
        let tip = |text: String| move |_: &mut Window, cx: &mut App| -> AnyView { cx.new(|_| ui::Tip(text.clone().into())).into() };
        let accent = c("accent");
        let tint = |a: f32| Hsla { a, ..accent };
        let label = if count == 1 { "Send 1 comment to the agent".to_owned() } else { format!("Send {count} comments to the agent") };
        let can_send = blocker.is_none();
        let can_pick = count > 0 && !self.sending;
        let main = div()
            .id("diff-send")
            .debug_selector(|| "diff-send".to_owned())
            .flex()
            .items_center()
            .gap(z(6.0))
            .h_full()
            .pl(z(9.0))
            .pr(z(8.0))
            .text_size(z(tokens::text::BODY))
            .font_weight(FontWeight::MEDIUM)
            .text_color(c("focus"))
            .tooltip(tip(blocker.map_or(label, str::to_owned)))
            .child(ui::icon(Icon::Send, 13.0, c("focus")))
            .child(count.to_string())
            .when(!can_send, |d| d.opacity(tokens::fade::DISABLED).cursor_default())
            .when(can_send, |d| {
                d.cursor_pointer().hover(move |s| s.bg(tint(0.12))).on_click(cx.listener(|this, _, window, cx| {
                    if let Err(e) = this.send(SendRequest::default(), window, cx) {
                        this.review_error = Some(format!("Couldn't send: {e}"));
                    }
                    cx.notify();
                }))
            });
        let more = div()
            .id("diff-send-more")
            .debug_selector(|| "diff-send-more".to_owned())
            .relative()
            .flex()
            .items_center()
            .justify_center()
            .h_full()
            .w(z(24.0))
            .border_l_1()
            .border_color(tint(0.3))
            .tooltip(tip("More ways to send".to_owned()))
            .child(ui::icon(Icon::ChevronDown, 12.0, c("focus")))
            .child(self.anchors.track("send-more"))
            .when(can_pick, |d| {
                d.cursor_pointer().hover(move |s| s.bg(tint(0.12))).on_click(cx.listener(|this, _, _, cx| {
                    this.send_menu = true;
                    this.menu_list = ui::MenuList::default();
                    cx.notify();
                }))
            });
        div()
            .flex()
            .flex_none()
            .items_center()
            .h(z(28.0))
            .rounded(z(tokens::radius::CONTROL))
            .border_1()
            .border_color(tint(0.4))
            .bg(tint(0.14))
            .overflow_hidden()
            .when(count == 0 || self.sending, |d| d.opacity(tokens::fade::DISABLED))
            .child(main)
            .child(more)
    }

    fn send_menu_entries(&self, targets: &data::SendTargets) -> Vec<ui::MenuEntry> {
        let blocked = "The agent waits on a prompt: answer it first";
        let note = "Send with a note\u{2026}";
        let mut entries = vec![if targets.blocked { ui::MenuEntry::disabled(note, Some(Icon::Send), blocked) } else { ui::MenuEntry::item("note", note, Some(Icon::Send), false) }];
        if !targets.others.is_empty() {
            entries.push(ui::MenuEntry::Separator);
        }
        for SendTarget { label, to, agent } in &targets.others {
            let (id, icon) = match (to, agent) {
                (Some(to), _) => (format!("to:{to}"), Icon::Chat),
                (_, Some(agent)) => (format!("agent:{agent}"), Icon::Terminal),
                _ => continue,
            };
            entries.push(ui::MenuEntry::item(id, format!("Send to {label}"), Some(icon), false));
        }
        if let Some(pull) = self.source.pull(&self.session) {
            entries.push(ui::MenuEntry::Separator);
            entries.push(ui::MenuEntry::item("github", format!("Post to GitHub PR #{}\u{2026}", pull.number), Some(Icon::ExternalLink), false));
        }
        entries
    }

    /// The note dialog of Send with a note.
    fn note_dialog(&self, cx: &mut Context<Self>) -> Option<AnyElement> {
        let note = self.note.as_ref()?;
        let keys = if cfg!(target_os = "macos") { "Cmd+Enter" } else { "Ctrl+Enter" };
        let view = cx.entity().downgrade();
        Some(
            ui::Dialog::new("diff-send-note", "Send with a note", Icon::Send)
                .child(ui::text_area(&note.input, format!("{keys} to send, Esc to cancel")))
                .actions(
                    ui::Button::new("diff-note-cancel", "Cancel", ui::ButtonKind::Secondary).on_click(cx.listener(|this, _, window, cx| this.close_note(window, cx))),
                    ui::Button::new("diff-note-send", "Send", ui::ButtonKind::Primary).kbd(keys).on_click(cx.listener(|this, _, window, cx| this.send_note(window, cx))),
                )
                .on_dismiss(move |window, cx| {
                    view.update(cx, |this, cx| this.close_note(window, cx)).ok();
                })
                .into_any_element(),
        )
    }

    /// The search field keeps its place and width with or without a query, so the toolbar never
    /// moves as the person types.
    fn search_field(&self) -> Div {
        let count = match (self.query.is_empty(), self.matches.len(), self.current) {
            (true, ..) => String::new(),
            (false, 0, _) => "No matches".into(),
            (false, n, Some(at)) => format!("{} of {n}", at + 1),
            (false, n, None) => format!("{n} found"),
        };
        div().w(z(240.0)).min_w(z(120.0)).child(ui::search_field(&self.search).child(div().flex_none().text_size(z(tokens::text::DETAIL)).text_color(c("dim")).child(count)))
    }

    fn rail(&self, cx: &mut Context<Self>) -> Stateful<Div> {
        let files = self.files();
        let current = self.key_file();
        let rows = stream::rail_rows(files, self.tree, &self.closed, &self.hidden());
        let viewed = files.iter().filter(|f| self.is_viewed(&f.path)).count();
        let hide = self.hide_viewed;
        let tree = self.tree;
        let current = current.filter(|_| !self.overview);
        // A fixed last row: the count and Hide viewed stay where they are with or without marks.
        let footer = div()
            .id("diff-rail-footer")
            .flex()
            .flex_none()
            .items_center()
            .gap(z(8.0))
            .h(z(32.0))
            .px(z(10.0))
            .border_t_1()
            .border_color(c("border"))
            .text_size(z(tokens::text::BODY))
            .text_color(c("muted"))
            .when(self.is_guest(), |d| d.child(div().flex_1().child(crate::confirm::count(files.len(), "file"))))
            .when(!self.is_guest(), |d| {
                d.child(
                    div()
                        .id("diff-hide-viewed")
                        .debug_selector(|| "diff-hide-viewed".to_owned())
                        .flex()
                        .flex_1()
                        .items_center()
                        .gap(z(8.0))
                        .cursor_pointer()
                        .on_click(cx.listener(|this, _, _, cx| this.toggle_hide_viewed(cx)))
                        .child(div().flex_1().child(format!("{viewed} of {} viewed", files.len())))
                        .child("Hide viewed")
                        .child(ui::Switch::new("diff-hide-viewed-switch", hide).label("Hide viewed").on_change({
                            let view = cx.entity();
                            move |_, _, cx| view.update(cx, |this, cx| this.toggle_hide_viewed(cx))
                        })),
                )
            })
            .child(
                sidebar_icons::header_button("diff-tree", if tree { Icon::List } else { Icon::Folder })
                    .debug_selector(|| "diff-tree".to_owned())
                    .tooltip(move |_, cx| cx.new(|_| ui::Tip(if tree { "Show a flat list" } else { "Show folders" }.into())).into())
                    .on_click(cx.listener(|this, _, _, cx| {
                        this.tree = !this.tree;
                        this.rebuild(cx);
                    })),
            );
        let rows =
            div().id("diff-rail-rows").flex().flex_col().flex_1().min_h_0().py(z(4.0)).overflow_y_scroll().text_size(z(tokens::text::BODY)).children(rows.into_iter().enumerate().map(|(i, row)| {
                match row {
                    RailRow::Dir { key, label, depth, open } => {
                        // A folder chain the rail joins ("src/ui") takes the icon of its last folder.
                        let icon = file_tree::for_folder(label.rsplit('/').next().unwrap_or(&label), open);
                        ui::tree::FILES
                            .row(depth, Some(open), file_tree::row_icon(icon), label)
                            .id(("diff-dir", i))
                            .cursor_pointer()
                            .hover(|s| s.bg(c("row_step")))
                            .on_click(cx.listener(move |this, _, _, cx| {
                                if !this.closed.remove(&key) {
                                    this.closed.insert(key.clone());
                                }
                                cx.notify();
                            }))
                            .into_any_element()
                    }
                    RailRow::File { file, depth } => {
                        let f = &files[file];
                        let name = if self.tree { f.path.rsplit('/').next().unwrap_or(&f.path).to_owned() } else { f.path.clone() };
                        let viewed = self.is_viewed(&f.path);
                        // A viewed file shows the check in its icon's place, so nothing moves.
                        let mark = if viewed {
                            ui::icon(Icon::Check, sidebar_icons::ROW_ICON, c("accent_text")).into_any_element()
                        } else {
                            file_tree::row_icon(file_tree::for_file(f.path.rsplit('/').next().unwrap_or(&f.path))).into_any_element()
                        };
                        let row = ui::tree::FILES
                            .row(depth, None, mark, div().when(viewed, |d| d.text_color(c("dim"))).child(name))
                            .id(("diff-rail", file))
                            .debug_selector(move || format!("diff-rail-{file}"))
                            .cursor_pointer()
                            .on_click(cx.listener(move |this, _, _, cx| this.reveal(file, cx)))
                            .on_mouse_down(
                                MouseButton::Right,
                                cx.listener(move |this, event: &MouseDownEvent, _, cx| {
                                    cx.stop_propagation();
                                    this.open_file_menu(file, ui::MenuAt::Pointer(event.position), cx);
                                }),
                            )
                            .child(counts(f, 11.5))
                            .child(
                                div()
                                    .flex_none()
                                    .w(z(12.0))
                                    .text_center()
                                    .font_family(mono())
                                    .font_weight(FontWeight::SEMIBOLD)
                                    .text_size(z(tokens::text::DETAIL))
                                    .text_color(status_color(f))
                                    .child(f.letter()),
                            );
                        if current == Some(file) { ui::quiet_selection(row).into_any_element() } else { row.hover(|s| s.bg(c("row_step"))).into_any_element() }
                    }
                }
            }));
        self.rail.panel("diff-rail-edge", |v: &mut Self| &mut v.rail, cx).id("diff-rail").flex().flex_col().when(self.share.is_none(), |d| d.child(self.overview_row(cx))).child(rows).child(footer)
    }

    fn body(&mut self, cx: &mut Context<Self>) -> AnyElement {
        let message = |text: String| div().flex_1().child(ui::empty_state(text, None)).into_any_element();
        if let Some(why) = self.share_off() {
            return div().flex_1().debug_selector(|| "share-diff-off".into()).child(ui::empty_state(why, None)).into_any_element();
        }
        let Some(changes) = &self.changes else {
            return match self.error.clone() {
                Some(e) => div().flex_1().child(ui::failed_note("diff-failed", e.into(), ui::Place::Pane, None)).into_any_element(),
                None => message("Reading the changes\u{2026}".into()),
            };
        };
        if let Some(why) = &changes.unavailable {
            return message(why.clone());
        }
        if changes.files.is_empty() {
            return message(format!("No changes: {}.", target_label(changes).to_lowercase()));
        }
        if self.overview {
            return self.overview_page(cx).into_any_element();
        }
        let sticky = self.current_file().and_then(|f| Some((f, self.files().get(f)?.clone()))).map(|(f, file)| self.file_header("diff-sticky", f, &file, cx));
        let error = self.error.clone().map(|e| format!("Couldn't read the changes again: {e}")).or_else(|| self.viewed_error.clone().map(|e| format!("Couldn't save the viewed mark: {e}")));
        div()
            .flex_1()
            .min_w_0()
            .h_full()
            .flex()
            .flex_col()
            .child(
                div()
                    .relative()
                    .flex_1()
                    .min_h_0()
                    .child(list(self.list.clone(), cx.processor(|this, ix, window, cx| this.render_item(ix, window, cx))).size_full())
                    .when_some(sticky, |d, header| d.child(div().absolute().top_0().left_0().right_0().child(header)))
                    .children(self.walk.map(|at| self.walk_bar(at, cx))),
            )
            .children(ui::connection_strip::errors("diff-errors", error.into_iter().chain(self.review_error.clone()).collect()))
            .into_any_element()
    }
}

fn comments_label(n: u32) -> String {
    if n == 1 { "1 comment".to_owned() } else { format!("{n} comments") }
}

/// `to` names where the text went as the person picked it: the answer's address is a terminal id such as `t4`.
fn sent_toast(sent: &data::Sent, to: &str) -> Value {
    json!({ "title": format!("Sent {} to {to}", comments_label(sent.sent)), "level": "info" })
}

/// A send that failed says why. When the daemon could not type the text it hands it back, so the toast stays and offers to copy it.
fn send_failed_toast(error: &data::SendError) -> Value {
    let mut actions: Vec<Value> = error.text.iter().map(|text| json!({ "label": "Copy comments", "name": "app.copy", "args": { "text": text } })).collect();
    actions.push(json!({ "label": "Dismiss" }));
    json!({ "title": "Couldn't send the review", "body": error.message, "level": "error", "sticky": error.text.is_some(), "actions": actions })
}

fn span_dim(text: String) -> Div {
    div().text_color(c("dim")).child(text)
}

/// The Markdown key of a commit's message body.
fn commit_key(commit: &CommitInfo) -> String {
    format!("cm:{}", commit.id)
}

/// A label and its value on one line of the Overview's facts column.
fn fact(label: &'static str, value: impl IntoElement) -> Div {
    div()
        .flex()
        .items_center()
        .justify_between()
        .gap(z(10.0))
        .min_h(z(24.0))
        .text_size(z(tokens::text::BODY))
        .child(div().flex_none().text_color(c("dim")).child(label))
        .child(div().min_w_0().truncate().child(value))
}

fn counts(file: &ChangedFile, size: f32) -> Div {
    div()
        .flex()
        .flex_none()
        .gap(z(5.0))
        .font_family(mono())
        .text_size(z(size))
        .when(!file.binary && file.additions > 0, |d| d.child(div().text_color(c("git_added")).child(format!("+{}", file.additions))))
        .when(!file.binary && file.deletions > 0, |d| d.child(div().text_color(c("git_removed")).child(format!("-{}", file.deletions))))
}

fn note_row(note: &Note) -> Div {
    let tone = if matches!(note, Note::Error(_)) { ui::danger() } else { c("dim") };
    div().px(z(16.0)).py(z(10.0)).text_size(z(tokens::text::BODY)).text_color(tone).child(note.text())
}

fn line_number(n: u32) -> Div {
    div().flex_none().w(z(44.0)).pr(z(8.0)).text_right().text_color(c("dim")).when(n > 0, |d| d.child(n.to_string()))
}

/// Syntax colors with the search marks laid over them as a background.
fn marked(spans: Vec<(std::ops::Range<usize>, HighlightStyle)>, marks: &[(std::ops::Range<usize>, bool)]) -> Vec<(std::ops::Range<usize>, HighlightStyle)> {
    if marks.is_empty() {
        return spans;
    }
    let marks =
        marks.iter().map(|(range, shown)| (range.clone(), HighlightStyle { background_color: Some(c(if *shown { "search_match_current" } else { "search_match" })), ..HighlightStyle::default() }));
    combine_highlights(spans, marks).collect()
}

fn row_tint(kind: RowKind) -> (Option<Hsla>, &'static str) {
    match kind {
        RowKind::Addition => (Some(c("diff_added_bg")), "+"),
        RowKind::Deletion => (Some(c("diff_removed_bg")), "-"),
        RowKind::Context => (None, " "),
    }
}

/// The new-side line the editor opens a row at. A removed row is not in the new file, so it opens at the nearest new-side line
/// below it in its hunk, else the line after the last one above it.
fn editor_line(rows: &[Row], r: usize) -> u32 {
    let new_line = |row: &Row| Some(row.new_line).filter(|_| row.kind != RowKind::Deletion).filter(|l| *l > 0);
    rows[r..].iter().find_map(new_line).or_else(|| rows[..r].iter().rev().find_map(new_line).map(|l| l + 1)).unwrap_or(1)
}

/// The line a row counts as when a comment points at it: a removed row by its old line, any other by its new one.
fn row_coord(row: &Row) -> (Side, u32) {
    if row.kind == RowKind::Deletion { (Side::Deletions, row.old_line) } else { (Side::Additions, row.new_line) }
}

/// The shared setting (shared.json) behind the Diff's line-wrap toggle: every diff pane in every window follows it.
const WRAP_KEY: &str = "diff.wrap";
/// The key shipped for `diff.wrap` (`w` is the walk), shown in the button's tooltip.
const WRAP_SHORTCUT: &str = "alt-z";

/// The widths of a row's gutter, in unzoomed pixels: unified has two line numbers and a marker, a split half one of each.
const UNIFIED_GUTTER: f32 = 44.0 + 44.0 + 16.0;
const SPLIT_GUTTER: f32 = 44.0 + 16.0;
/// The room after a row's text.
const ROW_END: f32 = 12.0;

/// Long lines wrap by default, as the diff always did.
fn wrap_lines() -> bool {
    crate::mods::shared(WRAP_KEY).and_then(|v| v.as_bool()).unwrap_or(true)
}

/// How a row lays out its code: wrapped on as many lines as it needs, or on one line shifted left by the stream's sideways scroll.
#[derive(Clone, Copy)]
struct Flow {
    wrap: bool,
    offset: Pixels,
}

impl Flow {
    /// Lines wrap, as in a page that has no sideways scroll to follow.
    fn wrapped() -> Self {
        Flow { wrap: true, offset: px(0.0) }
    }

    /// The code column of a row. Without wrapping the column clips its line, and `key` names the line for tests.
    fn code(self, key: String, text: StyledText, select: Option<&TextHook>) -> Div {
        let layout = text.layout().clone();
        let column = if self.wrap {
            div().flex_1().min_w_0().pr(z(ROW_END)).whitespace_normal().child(text)
        } else {
            div().flex_1().min_w_0().overflow_hidden().child(div().pr(z(ROW_END)).whitespace_nowrap().relative().left(-self.offset).debug_selector(move || key.clone()).child(text))
        };
        match select {
            Some(select) => select.code(column, &layout),
            None => column,
        }
    }
}

/// A row's pointer handlers and whether a selection covers it.
const ROW_GROUP: &str = "diff-row";

/// An earlier round's comment keeps its text apart from a live card's, which shares its id.
fn earlier_key(comment: &Comment) -> String {
    format!("ea:{}", comment.id)
}

/// The Markdown key of a person's comment. A draft's text changes when the person edits it, so the key carries the text too and
/// an edit draws a new view.
fn draft_key(comment: &Comment) -> String {
    use std::hash::{Hash, Hasher};
    let mut hasher = std::collections::hash_map::DefaultHasher::new();
    comment.text.hash(&mut hasher);
    format!("draft:{}:{:x}", comment.id, hasher.finish())
}

struct RowHook {
    down: Rc<dyn Fn(&MouseDownEvent, &mut Window, &mut App)>,
    over: Rc<dyn Fn(&mut App)>,
    selected: bool,
    /// A thread of the share covers the row: Some(true) when its card is the active one.
    thread: Option<bool>,
}

impl RowHook {
    /// The line numbers start a selection when pressed, or open the editor with the platform modifier.
    fn gutter(&self, gutter: Div) -> Div {
        let down = self.down.clone();
        gutter.cursor_pointer().on_mouse_down(MouseButton::Left, move |event, window, cx| down(event, window, cx))
    }

    /// The quiet row tint under the pointer, so a person sees the line before pressing.
    fn hover_tint() -> Div {
        div().absolute().inset_0().group_hover(ROW_GROUP, |s| s.bg(c("row_step")))
    }

    /// The tints of a row, its first children: the text and the gutter's marks paint over them, and a changed line keeps its own
    /// fill under them. A share thread's mark is opaque, so it comes first. Then the tint of `ui::quiet_selection`, or the hover's.
    fn under(&self) -> impl Iterator<Item = Div> {
        let thread = self.thread.map(|active| div().absolute().inset_0().bg(c(if active { "comment_mark_active" } else { "comment_mark" })));
        let row = if self.selected { div().absolute().inset_0().bg(c("row_selected")) } else { Self::hover_tint() };
        thread.into_iter().chain([row])
    }

    /// The row extends a selection that is being dragged.
    fn row(&self, row: Div) -> Div {
        let over = self.over.clone();
        row.relative().group(ROW_GROUP).on_mouse_move(move |event, _, cx| {
            if event.pressed_button == Some(MouseButton::Left) {
                over(cx);
            }
        })
    }
}

/// One side of a split row: its line number, marker and text, or an empty side where the other
/// side has a line with nothing across from it.
fn split_side(side: Option<(&data::Row, Vec<(std::ops::Range<usize>, HighlightStyle)>)>, new_side: bool, hook: Option<RowHook>, select: Option<TextHook>, flow: Flow) -> Div {
    let half = div().flex().w_1_2().min_w_0().when(new_side, |d| d.border_l_1().border_color(c("border")));
    let Some((row, spans)) = side else { return half.bg(c("raised")) };
    let (bg, marker) = row_tint(row.kind);
    let number = if new_side { row.new_line } else { row.old_line };
    let gutter = div()
        .flex()
        .flex_none()
        .debug_selector(move || format!("diff-gutter-{}-{number}", u8::from(new_side)))
        .child(line_number(number))
        .child(div().flex_none().w(z(16.0)).text_color(c("dim")).child(marker));
    let half = half.when_some(bg, |d, bg| d.bg(bg)).when_some(hook.as_ref(), |d, hook| d.children(hook.under())).child(match &hook {
        Some(hook) => hook.gutter(gutter).into_any_element(),
        None => gutter.into_any_element(),
    });
    let spans = match &select {
        Some(select) => select.paint(spans),
        None => spans,
    };
    let styled = StyledText::new(stream::shown_text(&row.text)).with_highlights(spans);
    let layout = styled.layout().clone();
    let half = half.child(flow.code(format!("diff-line-{}-{number}", u8::from(new_side)), styled, select.as_ref()));
    let half = match &select {
        Some(select) => select.row(half, &layout),
        None => half,
    };
    match hook {
        Some(hook) => hook.row(half),
        None => half,
    }
}

type SideRow<'a> = Option<(&'a data::Row, Vec<(std::ops::Range<usize>, HighlightStyle)>)>;

fn split_row(old: SideRow, new: SideRow, hooks: [Option<RowHook>; 2], texts: [Option<TextHook>; 2], flow: Flow) -> Div {
    let [old_hook, new_hook] = hooks;
    let [old_text, new_text] = texts;
    let name = format!("diff-pair-{}-{}", old.as_ref().map_or(0, |(r, _)| r.old_line), new.as_ref().map_or(0, |(r, _)| r.new_line));
    div()
        .flex()
        .min_h(z(20.0))
        .font_family(mono())
        .text_size(z(tokens::text::BODY))
        .line_height(z(20.0))
        .debug_selector(move || name.clone())
        .child(split_side(old, false, old_hook, old_text, flow))
        .child(split_side(new, true, new_hook, new_text, flow))
}

fn diff_row(row: &data::Row, spans: Vec<(std::ops::Range<usize>, HighlightStyle)>, hook: Option<RowHook>, select: Option<TextHook>, flow: Flow) -> Div {
    let (bg, marker) = row_tint(row.kind);
    let text = stream::shown_text(&row.text);
    let spans = match &select {
        Some(select) => select.paint(spans),
        None => spans,
    };
    let styled = StyledText::new(text).with_highlights(spans);
    let layout = styled.layout().clone();
    let (old_line, new_line) = (row.old_line, row.new_line);
    let gutter = div()
        .flex()
        .flex_none()
        .debug_selector(move || format!("diff-gutter-{old_line}-{new_line}"))
        .child(line_number(old_line))
        .child(line_number(new_line))
        .child(div().flex_none().w(z(16.0)).text_color(c("dim")).child(marker));
    let line = div()
        .flex()
        .min_h(z(20.0))
        .font_family(mono())
        .text_size(z(tokens::text::BODY))
        .line_height(z(20.0))
        .debug_selector(move || format!("diff-row-{old_line}-{new_line}"))
        .when_some(bg, |d, bg| d.bg(bg))
        .when_some(hook.as_ref(), |d, hook| d.children(hook.under()))
        .child(match &hook {
            Some(hook) => hook.gutter(gutter).into_any_element(),
            None => gutter.into_any_element(),
        })
        .child(flow.code(format!("diff-line-{old_line}-{new_line}"), styled, select.as_ref()));
    let line = match &select {
        Some(select) => select.row(line, &layout),
        None => line,
    };
    match hook {
        Some(hook) => hook.row(line),
        None => line,
    }
}

impl Focusable for DiffView {
    fn focus_handle(&self, _: &App) -> FocusHandle {
        self.focus.clone()
    }
}

impl Render for DiffView {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let _view = crate::bench::view("diff", cx);
        self.start(cx);
        self.mark_seen(cx);
        self.sync_thread_rows(cx);
        self.settle_nudge(cx);
        self.settle_box(cx);
        self.settle_overview_box(cx);
        self.sync_wrap();
        if !self.wrap_drawn {
            self.hscroll = self.hscroll.min(self.max_hscroll(window));
        }
        self.recolor_on_theme_change(cx);
        for input in self.composer.iter().map(|c| &c.input).chain(self.note.iter().map(|n| &n.input)).chain(self.publish.iter().map(|p| p.summary())) {
            input.update(cx, |state, _| state.set_editor_style(ui::input_style()));
        }
        // A comment box takes the letters: the diff's own keys (`c`, `j`) must not run while it has the keyboard.
        let typing = self.typing(window, cx);
        let menu = self.send_menu.then(|| {
            let view = cx.entity().downgrade();
            ui::menu(
                "diff-send-menu",
                self.anchors.below("send-more", Point::default()),
                &self.menu_list,
                self.send_menu_entries(&self.source.send_targets(&self.session)),
                cx.listener(|this, id: &SharedString, window, cx| this.pick_send(id, window, cx)),
                move |_, cx| {
                    view.update(cx, |this, cx| {
                        this.send_menu = false;
                        cx.notify();
                    })
                    .ok();
                },
            )
        });
        let file_menu = self.file_menu.as_ref().zip(self.menu_file()).map(|(menu, file)| {
            let view = cx.entity().downgrade();
            ui::menu("diff-file-menu", menu.at, &self.menu_list, self.file_menu_entries(file), cx.listener(|this, id: &SharedString, window, cx| this.pick_file_menu(id, window, cx)), move |_, cx| {
                view.update(cx, |this, cx| {
                    this.file_menu = None;
                    cx.notify();
                })
                .ok();
            })
        });
        let note = self.note_dialog(cx);
        let publish = self.publish_dialog(window, cx);
        let shows_rail = !self.rail.hidden() && self.changes.as_ref().map_or(self.had_files && self.error.is_none(), |c| c.unavailable.is_none() && !c.files.is_empty());
        let rail = shows_rail.then(|| self.rail(cx));
        let body = self.body(cx);
        let body = if self.composer_adrift() {
            let above = div().flex_none().py(z(6.0)).child(self.composer_card(self.adrift_label(), cx));
            div().flex_1().min_w_0().h_full().flex().flex_col().child(above).child(div().flex().flex_1().min_h_0().child(body)).into_any_element()
        } else {
            body
        };
        let body = match &self.share {
            Some(share) => share.threads.update(cx, |threads, cx| threads.beside(div().flex().flex_1().min_w_0().h_full().child(body), true, cx)).into_any_element(),
            None => body,
        };
        let mut keys = KeyContext::default();
        keys.add("View");
        // A share's pane takes none of the review's keys, which would write into the session's own review.
        keys.set("view", if self.share.is_some() { crate::sharing::diff::VIEW } else { VIEW });
        div()
            .id("diff-view")
            .size_full()
            .flex()
            .flex_col()
            .bg(c("surface"))
            .text_color(c("foreground"))
            .font_family(settings::get().ui_font_family.clone())
            .child(self.toolbar(cx))
            .children(self.commit_bar(cx).filter(|_| self.share.is_none()))
            .children(menu)
            .children(file_menu)
            .children(note)
            .children(publish)
            .when(self.rail.resizing(), |d| d.child(SideWidth::drag_listener(|v: &mut Self| &mut v.rail, cx)))
            .when(self.overview_facts.resizing(), |d| d.child(SideWidth::drag_listener(|v: &mut Self| &mut v.overview_facts, cx)))
            .child(
                // The keys live on the rail and stream, not the toolbar: typing in a picker's search must not move the diff.
                div()
                    .id("diff-body")
                    .when(!typing, |d| d.key_context(keys))
                    .track_focus(&self.focus)
                    .on_mouse_down(
                        MouseButton::Left,
                        cx.listener(|this, _, window, cx| {
                            // A press on code started a new selection first (children get the press before the body).
                            if this.text_selection.as_ref().is_some_and(|s| !s.dragging) {
                                this.text_selection = None;
                                cx.notify();
                            }
                            this.focus.focus(window, cx)
                        }),
                    )
                    .when(self.text_selection.is_some(), |d| {
                        d.on_action(cx.listener(|this, _: &gpui_base::input::Copy, _, cx| {
                            if !this.copy_text_selection(cx) {
                                cx.propagate();
                            }
                        }))
                    })
                    .on_mouse_up(MouseButton::Left, cx.listener(|this, _, window, cx| this.drag_end(window, cx)))
                    .on_mouse_up_out(MouseButton::Left, cx.listener(|this, _, window, cx| this.drag_end(window, cx)))
                    .flex()
                    .flex_1()
                    .min_h_0()
                    .when_some(rail, |d, rail| d.child(rail))
                    .child(body),
            )
    }
}

#[cfg(test)]
mod share_tests;

#[cfg(test)]
mod tests {
    // Not `super::*`: gpui's glob import brings its own `test` attribute.
    use std::sync::{Arc, Mutex};

    use gpui::{
        AppContext as _, Context, Entity, Focusable as _, IntoElement, Modifiers, MouseButton, ParentElement as _, Pixels, Point, Render, ScrollDelta, ScrollEvent, ScrollSource, Styled as _,
        TestAppContext, TouchPhase, VisualTestContext, Window, div, point, px,
    };
    use serde_json::json;

    use super::data::{
        Base, ChangedFile, Changes, CommentKind, CommentStatus, CommentWrite, CommitInfo, DiffSource, Dismiss, FileDiff, Hunk, PublishError, PublishEvent, PublishRequest, Published, PublishedOutside,
        PublishedPull, ReviewState, Row, RowKind, SendError, SendRequest, SendTarget, SendTargets, Sent, SessionPull, Side, Target,
    };
    use super::stream::{self, Item, Step};
    use super::text_select::Column;
    use super::{DiffView, target_label};
    use crate::ui;

    #[derive(Default)]
    struct Fake {
        changes: Changes,
        /// The paths of each `diff.files` call.
        asked: Arc<Mutex<Vec<Vec<String>>>>,
        /// The target of each `diff.changes` call.
        targets: Arc<Mutex<Vec<Target>>>,
        /// Hunks as `(header, line)` that `diff.files` answers with; two small ones when empty.
        hunks: Vec<(&'static str, u32)>,
        /// The last line `diff.context` can read; 12 when 0.
        file_end: u32,
        /// `(path, from, to)` of each `diff.context` call.
        context: Arc<Mutex<Vec<(String, u32, u32)>>>,
        /// The session's viewed marks, as review.state answers them.
        marks: Arc<Mutex<super::data::ViewedMarks>>,
        refuse_marks: bool,
        /// The open reviews, as review.state answers them.
        reviews: Arc<Mutex<ReviewState>>,
        /// review.state fails, as it does before the daemon answers.
        no_daemon: Arc<Mutex<bool>>,
        /// review.state fails because the daemon no longer has the session.
        session_gone: Arc<Mutex<bool>>,
        state_reads: Arc<Mutex<u32>>,
        branch_reads: Arc<Mutex<u32>>,
        dismissed: Arc<Mutex<Vec<Dismiss>>>,
        descriptions_cleared: Arc<Mutex<u32>>,
        seen_calls: Arc<Mutex<u32>>,
        /// The target and write of each `review.comment` call.
        comments: Arc<Mutex<Vec<(Target, CommentWrite)>>>,
        /// `review.comment` fails with this.
        comment_error: Option<String>,
        uncommented: Arc<Mutex<Vec<String>>>,
        sends: Arc<Mutex<Vec<SendRequest>>>,
        /// `review.send` fails with this instead of typing the text.
        send_error: Option<SendError>,
        /// The session's agent waits on a prompt.
        blocked: bool,
        others: Vec<SendTarget>,
        /// The open GitHub pull request of the session's branch, as the session rows say.
        pull: Option<u64>,
        /// What `review.publish` answers.
        plan: Published,
        /// A dry run fails with this.
        dry_error: Option<PublishError>,
        /// A post fails with this; a dry run still answers.
        post_error: Option<PublishError>,
        published: Arc<Mutex<Vec<PublishRequest>>>,
        /// Every row of `diff.files` is a line far wider than the window.
        long_lines: bool,
        /// The rows of the one hunk `diff.files` answers with, in place of the default hunks.
        rows: Vec<Row>,
    }

    impl Fake {
        /// A second handle on the same recordings, for a test to read after the view took the first.
        fn spare(&self) -> Fake {
            Fake {
                changes: self.changes.clone(),
                reviews: self.reviews.clone(),
                no_daemon: self.no_daemon.clone(),
                session_gone: self.session_gone.clone(),
                state_reads: self.state_reads.clone(),
                dismissed: self.dismissed.clone(),
                descriptions_cleared: self.descriptions_cleared.clone(),
                seen_calls: self.seen_calls.clone(),
                comments: self.comments.clone(),
                uncommented: self.uncommented.clone(),
                sends: self.sends.clone(),
                published: self.published.clone(),
                ..Fake::default()
            }
        }
    }

    impl DiffSource for Fake {
        fn changes(&self, _: &str, target: &Target) -> Result<Changes, String> {
            self.targets.lock().unwrap().push(target.clone());
            Ok(self.changes.clone())
        }
        fn files(&self, _: &str, _: &Target, paths: &[String]) -> Result<Vec<FileDiff>, String> {
            self.asked.lock().unwrap().push(paths.to_vec());
            let hunk = |header: &str, line| Hunk {
                header: header.into(),
                rows: vec![Row { kind: RowKind::Addition, old_line: 0, new_line: line, text: if self.long_lines { "word ".repeat(300) } else { "fn a() {}".into() } }],
            };
            Ok(paths
                .iter()
                .map(|p| FileDiff {
                    path: p.clone(),
                    state: "text".into(),
                    version: "v1".into(),
                    hunks: if !self.rows.is_empty() {
                        vec![Hunk { header: "@@ -1,4 +1,4 @@".into(), rows: self.rows.clone() }]
                    } else if self.hunks.is_empty() {
                        vec![hunk("@@ -5 +5 @@", 5), hunk("@@ -9 +9 @@", 9)]
                    } else {
                        self.hunks.iter().map(|(h, l)| hunk(h, *l)).collect()
                    },
                    error: None,
                })
                .collect())
        }
        fn context(&self, _: &str, _: &Target, path: &str, from: u32, to: u32) -> Result<Vec<Row>, String> {
            self.context.lock().unwrap().push((path.to_owned(), from, to));
            Ok((from..=to.min(if self.file_end == 0 { 12 } else { self.file_end })).map(|n| Row { kind: RowKind::Context, old_line: n, new_line: n, text: format!("line {n}") }).collect())
        }
        fn branches(&self, _: &str) -> Result<Vec<String>, String> {
            *self.branch_reads.lock().unwrap() += 1;
            if *self.no_daemon.lock().unwrap() {
                return Err("no ktrl daemon answers".into());
            }
            Ok(vec!["refs/remotes/origin/dev".into()])
        }
        fn viewed(&self, _: &str) -> Result<super::data::ViewedMarks, String> {
            Ok(self.marks.lock().unwrap().clone())
        }
        fn set_viewed(&self, _: &str, path: &str, version: &str, viewed: bool) -> Result<super::data::ViewedMarks, String> {
            if self.refuse_marks {
                return Err("the store is busy".into());
            }
            let mut marks = self.marks.lock().unwrap();
            if viewed {
                marks.insert(path.into(), version.into())
            } else {
                marks.remove(path)
            };
            Ok(marks.clone())
        }
        fn state(&self, _: &str) -> Result<ReviewState, super::data::ReadFailure> {
            *self.state_reads.lock().unwrap() += 1;
            if *self.no_daemon.lock().unwrap() {
                return Err("no ktrl daemon answers".into());
            }
            if *self.session_gone.lock().unwrap() {
                return Err(super::data::ReadFailure { message: "no session s-gone".into(), session_gone: true });
            }
            Ok(self.reviews.lock().unwrap().clone())
        }
        fn clear_description(&self, _: &str) -> Result<ReviewState, String> {
            *self.descriptions_cleared.lock().unwrap() += 1;
            let mut state = self.reviews.lock().unwrap();
            state.description = None;
            Ok(state.clone())
        }
        fn dismiss(&self, _: &str, target: Dismiss) -> Result<ReviewState, String> {
            self.dismissed.lock().unwrap().push(target.clone());
            let mut state = self.reviews.lock().unwrap();
            match &target {
                Dismiss::Comment(id) => state.open.iter_mut().flat_map(|r| r.comments.iter_mut()).filter(|c| &c.id == id).for_each(|c| c.status = CommentStatus::Dismissed),
                Dismiss::Review(id) => state.open.retain(|r| &r.id != id),
            }
            state.open.retain(|r| r.open_comments().next().is_some());
            Ok(state.clone())
        }
        fn seen(&self, _: &str) -> Result<ReviewState, String> {
            *self.seen_calls.lock().unwrap() += 1;
            let mut state = self.reviews.lock().unwrap();
            state.unseen = false;
            Ok(state.clone())
        }
        fn comment(&self, _: &str, target: &Target, write: CommentWrite) -> Result<ReviewState, String> {
            self.comments.lock().unwrap().push((target.clone(), write.clone()));
            if let Some(error) = &self.comment_error {
                return Err(error.clone());
            }
            let mut state = self.reviews.lock().unwrap();
            let draft = state.draft.get_or_insert_with(|| super::data::Review { id: "rv-d".into(), ..Default::default() });
            let id = format!("rc-d{}", draft.comments.len() + 1);
            match write {
                CommentWrite::New { kind, path, start, end, version, text } => draft.comments.push(super::data::Comment {
                    id,
                    review: "rv-d".into(),
                    kind,
                    path,
                    start_side: start.map(|s| s.0),
                    start_line: start.map_or(0, |s| s.1),
                    end_side: end.map(|s| s.0),
                    end_line: end.map_or(0, |s| s.1),
                    version: version.unwrap_or_default(),
                    text,
                    target: Some(target.clone()),
                    ..Default::default()
                }),
                CommentWrite::Reply { parent, text } => {
                    draft.comments.push(super::data::Comment { id, review: "rv-d".into(), parent: Some(parent), text, target: Some(target.clone()), ..Default::default() })
                }
                CommentWrite::Edit { id, text } => draft.comments.iter_mut().filter(|c| c.id == id).for_each(|c| c.text = text.clone()),
            }
            Ok(state.clone())
        }
        fn uncomment(&self, _: &str, comment: &str) -> Result<ReviewState, String> {
            self.uncommented.lock().unwrap().push(comment.to_owned());
            let mut state = self.reviews.lock().unwrap();
            if let Some(draft) = &mut state.draft {
                draft.comments.retain(|c| c.id != comment);
            }
            if state.draft.as_ref().is_some_and(|d| d.comments.is_empty()) {
                state.draft = None;
            }
            Ok(state.clone())
        }
        fn send(&self, _: &str, request: SendRequest) -> Result<Sent, SendError> {
            self.sends.lock().unwrap().push(request);
            if let Some(error) = &self.send_error {
                return Err(error.clone());
            }
            let mut state = self.reviews.lock().unwrap();
            let sent = state.draft.take().map_or(0, |d| d.comments.len()) + state.open.iter().map(|r| r.open_comments().count()).sum::<usize>();
            state.open.clear();
            Ok(Sent { address: "t4".into(), sent: sent as u32, text: "# Code Review Feedback".into() })
        }
        fn send_targets(&self, _: &str) -> SendTargets {
            SendTargets { agent: None, blocked: self.blocked, others: self.others.clone() }
        }
        fn pull(&self, _: &str) -> Option<SessionPull> {
            self.pull.map(|number| SessionPull { number })
        }
        fn publish(&self, _: &str, request: PublishRequest) -> Result<Published, PublishError> {
            self.published.lock().unwrap().push(request.clone());
            let error = if request.dry_run { &self.dry_error } else { &self.post_error };
            if let Some(error) = error {
                return Err(error.clone());
            }
            Ok(Published { review_url: (!request.dry_run).then(|| "https://github.com/acme/web/pull/7#pullrequestreview-1".to_owned()), ..self.plan.clone() })
        }
    }

    fn changed(n: usize) -> Changes {
        let files = (0..n).map(|i| ChangedFile { path: format!("src/f{i:04}.rs"), status: "modified".into(), additions: 1, ..ChangedFile::default() }).collect();
        Changes { default_branch: "main".into(), branch_available: true, files, ..Changes::default() }
    }

    struct Host(Entity<DiffView>);

    impl Render for Host {
        fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
            div().size_full().child(self.0.clone())
        }
    }

    fn open(cx: &mut TestAppContext, fake: Fake) -> (Entity<DiffView>, &mut VisualTestContext) {
        cx.update(ktrlr_shell::init);
        let (host, cx) = cx.add_window_view(|window, cx| Host(cx.new(|cx| DiffView::from_props(&json!({ "session": "s-1", "machine": "local" }), Arc::new(fake), window, cx))));
        cx.run_until_parked();
        let view = cx.read(|cx| host.read(cx).0.clone());
        (view, cx)
    }

    /// A tab that draws its pane only while it is shown.
    struct Tab {
        view: Entity<DiffView>,
        shown: bool,
    }

    impl Render for Tab {
        fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
            div().size_full().children(self.shown.then(|| self.view.clone()))
        }
    }

    fn open_hidden(cx: &mut TestAppContext, fake: Fake) -> (Entity<Tab>, Entity<DiffView>, &mut VisualTestContext) {
        cx.update(ktrlr_shell::init);
        let (tab, cx) = cx.add_window_view(|window, cx| Tab { view: cx.new(|cx| DiffView::from_props(&json!({ "session": "s-1" }), Arc::new(fake), window, cx)), shown: false });
        cx.run_until_parked();
        let view = cx.read(|cx| tab.read(cx).view.clone());
        (tab, view, cx)
    }

    fn show(tab: &Entity<Tab>, cx: &mut VisualTestContext, shown: bool) {
        tab.update(cx, |tab, cx| {
            tab.shown = shown;
            cx.notify();
        });
        cx.update(|window, cx| window.draw(cx).clear(cx));
        cx.run_until_parked();
    }

    /// t-04bkriaq: every restored pane read at a relaunch, and the one on screen waited behind them.
    #[gpui::test]
    fn a_pane_reads_once_it_is_drawn_and_not_before(cx: &mut TestAppContext) {
        let fake = Fake { changes: changed(2), reviews: Arc::new(Mutex::new(reviewed(true))), ..Fake::default() };
        let (targets, branch_reads, spare) = (fake.targets.clone(), fake.branch_reads.clone(), fake.spare());
        let (tab, view, cx) = open_hidden(cx, fake);
        let calls = || (targets.lock().unwrap().len(), *branch_reads.lock().unwrap(), *spare.state_reads.lock().unwrap(), *spare.seen_calls.lock().unwrap());
        for _ in 0..20 {
            crate::daemon::count_gap_for_test("local");
            view.update(cx, |v, cx| v.on_daemon_news(cx));
        }
        cx.run_until_parked();
        assert_eq!(calls(), (0, 0, 0, 0), "neither a reconnect nor news reads a pane nobody has seen, and its review stays new");

        show(&tab, cx, true);
        assert_eq!(calls(), (1, 1, 1, 1), "the first draw reads each once and marks the review seen");
        cx.read(|cx| assert_eq!(view.read(cx).loaded.len(), 2, "with the rows of its files"));

        show(&tab, cx, false);
        show(&tab, cx, true);
        assert_eq!(calls(), (1, 1, 1, 1), "showing it again reads nothing new");
    }

    #[gpui::test]
    fn a_review_that_comes_while_the_pane_is_hidden_stays_new_until_it_is_drawn(cx: &mut TestAppContext) {
        let fake = Fake { changes: changed(2), reviews: Arc::new(Mutex::new(reviewed(false))), ..Fake::default() };
        let spare = fake.spare();
        let (tab, view, cx) = open_hidden(cx, fake);
        let seen = || *spare.seen_calls.lock().unwrap();
        show(&tab, cx, true);
        show(&tab, cx, false);
        *spare.reviews.lock().unwrap() = reviewed(true);
        view.update(cx, |v, cx| v.on_review_changed(cx));
        cx.run_until_parked();
        cx.read(|cx| assert!(view.read(cx).reviews.as_ref().unwrap().unseen, "the hidden pane has read it"));
        assert_eq!(seen(), 0, "and nobody has seen it");
        show(&tab, cx, true);
        assert_eq!(seen(), 1);
        show(&tab, cx, false);
        show(&tab, cx, true);
        assert_eq!(seen(), 1, "one draw marks it");
    }

    #[gpui::test]
    fn a_command_can_wait_for_the_first_read_of_a_pane_nobody_has_seen(cx: &mut TestAppContext) {
        let fake = Fake { changes: changed(2), ..Fake::default() };
        let spare = fake.spare();
        let (_tab, view, cx) = open_hidden(cx, fake);
        let ended = view.update(cx, |v, cx| v.first_read(cx)).expect("the read runs");
        assert_eq!(rows_when_ended(&view, &ended, cx), Some(2), "it ends once the rows are there");
        act(&view, cx, "diff.comment", json!({ "path": "src/f0000.rs", "line": 5, "text": "from a script" }));
        assert_eq!(spare.comments.lock().unwrap().len(), 1, "the row is there to comment on");
        assert!(view.update(cx, |v, cx| v.first_read(cx)).is_none(), "a pane that has read makes no command wait");
    }

    /// How many files had their rows at the moment the first read ended. None: it did not end.
    fn rows_when_ended(view: &Entity<DiffView>, ended: &async_channel::Receiver<()>, cx: &mut VisualTestContext) -> Option<usize> {
        let rows = std::rc::Rc::new(std::cell::Cell::new(None));
        let (seen, view, ended) = (rows.clone(), view.clone(), ended.clone());
        cx.update(|_, cx| {
            cx.spawn(async move |cx| {
                let _ = ended.recv().await;
                seen.set(Some(view.read_with(cx, |v, _| v.loaded.len())));
            })
            .detach();
        });
        cx.run_until_parked();
        rows.get()
    }

    #[gpui::test]
    fn a_new_target_during_the_first_read_makes_a_command_wait_for_its_rows(cx: &mut TestAppContext) {
        let fake = Fake { changes: changed(2), ..Fake::default() };
        let targets = fake.targets.clone();
        let (_tab, view, cx) = open_hidden(cx, fake);
        let ended = view.update(cx, |v, cx| {
            let ended = v.first_read(cx).expect("the read runs");
            v.set_target(Target { base: Base::Staged, ..Target::default() }, cx);
            ended
        });
        assert_eq!(rows_when_ended(&view, &ended, cx), Some(2));
        assert_eq!(targets.lock().unwrap().last().map(|t| t.base), Some(Base::Staged));
    }

    #[gpui::test]
    fn the_wait_for_a_first_read_ends_when_the_read_fails(cx: &mut TestAppContext) {
        let fake = Fake::default();
        *fake.no_daemon.lock().unwrap() = true;
        let (_tab, view, cx) = open_hidden(cx, fake);
        let ended = view.update(cx, |v, cx| v.first_read(cx)).expect("the read runs");
        cx.run_until_parked();
        assert!(ended.is_closed());
    }

    #[gpui::test]
    fn a_new_target_on_a_pane_nobody_has_seen_reads_only_that_target(cx: &mut TestAppContext) {
        let fake = Fake { changes: changed(2), ..Fake::default() };
        let targets = fake.targets.clone();
        let (_tab, view, cx) = open_hidden(cx, fake);
        act(&view, cx, "diff.target", json!({ "base": "staged" }));
        cx.run_until_parked();
        assert_eq!(targets.lock().unwrap().iter().map(|t| t.base).collect::<Vec<_>>(), [Base::Staged]);
    }

    /// An agent that keeps writing makes news during each read, and a command must not wait for the last of them.
    #[gpui::test]
    fn news_during_the_first_read_does_not_hold_a_command(cx: &mut TestAppContext) {
        const WRITES: usize = 20;
        let fake = Fake { changes: changed(2), ..Fake::default() };
        let targets = fake.targets.clone();
        let (_tab, view, cx) = open_hidden(cx, fake);
        let reads = targets.clone();
        cx.update(|_, cx| {
            cx.observe(&view, move |view, cx| {
                if reads.lock().unwrap().len() < WRITES {
                    crate::daemon::count_gap_for_test("local");
                    view.update(cx, |v, cx| v.on_daemon_news(cx));
                }
            })
            .detach();
        });
        let ended = view.update(cx, |v, cx| {
            let ended = v.first_read(cx).expect("the read runs");
            cx.notify();
            ended
        });
        let at_the_end = std::rc::Rc::new(std::cell::Cell::new(None));
        let (seen, reads) = (at_the_end.clone(), targets.clone());
        cx.update(|_, cx| {
            cx.spawn(async move |_| {
                let _ = ended.recv().await;
                seen.set(Some(reads.lock().unwrap().len()));
            })
            .detach();
        });
        cx.run_until_parked();
        assert!(targets.lock().unwrap().len() >= WRITES, "the news is read all the while");
        assert!(at_the_end.get().is_some_and(|reads| reads < WRITES / 2), "the command waited for {:?} reads", at_the_end.get());
    }

    /// With no files to read, the list and the reviews race: some of the seeds answer the reviews last.
    #[gpui::test(iterations = 50)]
    fn the_wait_for_a_first_read_ends_whichever_answer_comes_last(cx: &mut TestAppContext) {
        let (_tab, view, cx) = open_hidden(cx, Fake { changes: changed(0), ..Fake::default() });
        let ended = view.update(cx, |v, cx| v.first_read(cx)).expect("the read runs");
        cx.run_until_parked();
        assert!(ended.is_closed());
    }

    #[gpui::test]
    fn the_target_a_pane_has_already_still_starts_it(cx: &mut TestAppContext) {
        let fake = Fake { changes: changed(2), ..Fake::default() };
        let targets = fake.targets.clone();
        let (_tab, view, cx) = open_hidden(cx, fake);
        act(&view, cx, "diff.target", json!({ "base": "branch" }));
        cx.run_until_parked();
        assert_eq!(targets.lock().unwrap().len(), 1);
    }

    #[test]
    fn the_toolbar_names_what_the_daemon_compared() {
        let mut changes = changed(0);
        assert_eq!(target_label(&changes), "Branch against main");
        changes.resolved = Target { base: Base::Branch, against: Some("refs/remotes/origin/dev".into()), commit: None, ..Target::default() };
        assert_eq!(target_label(&changes), "Branch against origin/dev");
        changes.resolved = Target { base: Base::Commit, against: None, commit: Some("0123456789".into()), ..Target::default() };
        assert_eq!(target_label(&changes), "Commit 0123456");
    }

    #[gpui::test]
    fn the_first_window_reads_on_open_and_the_rest_only_as_they_come_into_view(cx: &mut TestAppContext) {
        let fake = Fake { changes: changed(450), ..Fake::default() };
        let asked = fake.asked.clone();
        let (view, cx) = open(cx, fake);
        let first = asked.lock().unwrap().clone();
        assert_eq!(first.len(), 1, "one read for the first window: {:?}", first.iter().map(Vec::len).collect::<Vec<_>>());
        assert_eq!((first[0].len(), first[0][0].as_str()), (stream::WINDOW, "src/f0000.rs"));
        view.update(cx, |v, cx| v.reveal(420, cx));
        cx.run_until_parked();
        let windows: Vec<String> = asked.lock().unwrap().iter().map(|p| p[0].clone()).collect();
        assert_eq!(windows, ["src/f0000.rs", "src/f0400.rs"], "revealing a file reads its window and no other");
        view.update(cx, |v, cx| v.reveal(421, cx));
        cx.run_until_parked();
        assert_eq!(asked.lock().unwrap().len(), 2, "a window is read once per read of the change list");
    }

    /// The file tree's right edge resizes it while held. The drag ends without a release, so the
    /// test keeps no width in shared.json.
    #[gpui::test]
    fn dragging_the_file_trees_edge_widens_it(cx: &mut TestAppContext) {
        let (_view, cx) = open(cx, Fake { changes: changed(2), ..Fake::default() });
        let row = cx.debug_bounds("diff-rail-0").expect("the tree is open").size.width;
        let edge = cx.debug_bounds("diff-rail-edge").expect("the tree has a resize edge").center();
        cx.simulate_mouse_down(edge, gpui::MouseButton::Left, Modifiers::none());
        cx.simulate_event(gpui::MouseMoveEvent { position: gpui::point(edge.x + gpui::px(80.0), edge.y), modifiers: Modifiers::none(), pressed_button: Some(gpui::MouseButton::Left) });
        cx.run_until_parked();
        let wider = cx.debug_bounds("diff-rail-0").unwrap().size.width;
        assert!((wider - row - gpui::px(80.0)).abs() < gpui::px(1.0), "{row:?} -> {wider:?}");
    }

    #[gpui::test]
    fn a_header_click_folds_its_file_and_a_refresh_keeps_the_fold(cx: &mut TestAppContext) {
        let (view, cx) = open(cx, Fake { changes: changed(2), ..Fake::default() });
        let rows = |view: &Entity<DiffView>, cx: &mut VisualTestContext| cx.read(|cx| view.read(cx).items.iter().filter(|i| matches!(i, Item::Row(..))).count());
        assert_eq!(rows(&view, cx), 4);
        view.update(cx, |v, cx| v.toggle_fold(0, cx));
        assert_eq!(rows(&view, cx), 2);
        view.update(cx, |v, cx| v.refresh(cx));
        cx.run_until_parked();
        assert_eq!(rows(&view, cx), 2, "the fold is view state and outlives a read");
    }

    #[gpui::test]
    fn a_session_with_no_checkout_says_why(cx: &mut TestAppContext) {
        let changes = Changes { unavailable: Some("A chat has no checkout.".into()), ..Changes::default() };
        let (view, cx) = open(cx, Fake { changes, ..Fake::default() });
        cx.read(|cx| assert!(view.read(cx).items.is_empty()));
        assert!(cx.debug_bounds("diff-rail-0").is_none(), "no rail without files");
    }

    fn act(view: &Entity<DiffView>, cx: &mut VisualTestContext, name: &str, args: serde_json::Value) -> serde_json::Value {
        let answer = view.update_in(cx, |v, window, cx| v.act(name, &args, window, cx)).unwrap();
        cx.run_until_parked();
        answer
    }

    fn long_lines(cx: &mut TestAppContext) -> (Entity<DiffView>, &mut VisualTestContext) {
        open(cx, Fake { changes: changed(1), long_lines: true, ..Fake::default() })
    }

    fn row_height(cx: &mut VisualTestContext, selector: &'static str) -> Pixels {
        cx.debug_bounds(selector).unwrap_or_else(|| panic!("{selector} is drawn")).size.height
    }

    fn scroll_over(cx: &mut VisualTestContext, selector: &'static str, delta: Point<Pixels>) {
        let position = cx.debug_bounds(selector).unwrap_or_else(|| panic!("{selector} is drawn")).center();
        cx.simulate_event(ScrollEvent { position, delta: ScrollDelta::Pixels(delta), modifiers: Modifiers::none(), touch_phase: TouchPhase::Moved, source: ScrollSource::default() });
        cx.run_until_parked();
    }

    #[gpui::test]
    fn diff_wrap_flips_the_shared_choice_and_a_new_pane_reads_it(cx: &mut TestAppContext) {
        let (view, cx) = open(cx, Fake { changes: changed(1), ..Fake::default() });
        assert_eq!(act(&view, cx, "diff.wrap", json!({}))["wrap"], false);
        assert_eq!(crate::mods::shared(super::WRAP_KEY), Some(json!(false)));
        let (second, cx) = open(cx, Fake { changes: changed(1), ..Fake::default() });
        assert!(cx.read(|cx| !second.read(cx).wrap_drawn), "a pane opened later starts with lines kept whole");
        assert_eq!(act(&second, cx, "diff.wrap", json!({}))["wrap"], true);
        assert_eq!(crate::mods::shared(super::WRAP_KEY), Some(json!(true)));
    }

    #[gpui::test]
    fn another_panes_choice_reaches_this_one_at_its_next_draw(cx: &mut TestAppContext) {
        let (view, cx) = long_lines(cx);
        let wrapped = row_height(cx, "diff-row-0-5");
        crate::mods::set_shared(super::WRAP_KEY.into(), json!(false));
        view.update(cx, |_, cx| cx.notify());
        cx.run_until_parked();
        assert!(row_height(cx, "diff-row-0-5") < wrapped);
        crate::mods::set_shared(super::WRAP_KEY.into(), json!(true));
    }

    #[gpui::test]
    fn a_long_row_is_one_line_tall_unwrapped_and_taller_wrapped_in_either_layout(cx: &mut TestAppContext) {
        let (view, cx) = long_lines(cx);
        let line = crate::settings::z(20.0);
        for (layout, row) in [("unified", "diff-row-0-5"), ("split", "diff-pair-0-5")] {
            if layout == "split" {
                act(&view, cx, "diff.split", json!({}));
            }
            assert!(row_height(cx, row) > line, "{layout}: wrapped, the row grows");
            act(&view, cx, "diff.wrap", json!({}));
            assert_eq!(row_height(cx, row), line, "{layout}");
            act(&view, cx, "diff.wrap", json!({}));
            assert!(row_height(cx, row) > line, "{layout}: wrapping again grows the row back");
        }
    }

    #[gpui::test]
    fn sideways_scroll_moves_the_code_but_not_the_gutter_and_stops_at_both_ends(cx: &mut TestAppContext) {
        let (view, cx) = long_lines(cx);
        act(&view, cx, "diff.wrap", json!({}));
        let (text, gutter) = (cx.debug_bounds("diff-line-0-5").unwrap().origin.x, cx.debug_bounds("diff-gutter-0-5").unwrap());
        scroll_over(cx, "diff-row-0-5", point(px(40.0), px(0.0)));
        assert_eq!(cx.debug_bounds("diff-line-0-5").unwrap().origin.x, text, "nothing to the left of the start");
        scroll_over(cx, "diff-row-0-5", point(px(-60.0), px(0.0)));
        assert_eq!(cx.debug_bounds("diff-line-0-5").unwrap().origin.x, text - px(60.0));
        assert_eq!(cx.debug_bounds("diff-gutter-0-5").unwrap(), gutter, "the line numbers stay");
        scroll_over(cx, "diff-row-0-5", point(px(-1_000_000.0), px(0.0)));
        let (end, max) = view.update_in(cx, |v, window, _| (v.hscroll, v.max_hscroll(window)));
        assert!(end > px(60.0) && end == max, "the end of the longest line stops it: {end:?} of {max:?}");
        scroll_over(cx, "diff-row-0-5", point(px(1_000_000.0), px(0.0)));
        assert_eq!(cx.debug_bounds("diff-line-0-5").unwrap().origin.x, text, "back at the start it stops");
    }

    #[gpui::test]
    fn split_halves_clip_their_code_and_share_one_sideways_offset(cx: &mut TestAppContext) {
        let (view, cx) = long_lines(cx);
        act(&view, cx, "diff.split", json!({}));
        act(&view, cx, "diff.wrap", json!({}));
        let new_side = cx.debug_bounds("diff-line-1-5").unwrap().origin.x;
        scroll_over(cx, "diff-pair-0-5", point(px(-30.0), px(0.0)));
        assert_eq!(cx.debug_bounds("diff-line-1-5").unwrap().origin.x, new_side - px(30.0));
    }

    fn code_rows() -> Vec<Row> {
        let row = |kind, old_line, new_line, text: &str| Row { kind, old_line, new_line, text: text.into() };
        vec![
            row(RowKind::Context, 1, 1, "let a = 1;"),
            row(RowKind::Deletion, 2, 0, "old_one"),
            row(RowKind::Deletion, 3, 0, "old_two"),
            row(RowKind::Addition, 0, 2, "new_one"),
            row(RowKind::Addition, 0, 3, "\tnew_two"),
            row(RowKind::Context, 4, 4, "tail();"),
        ]
    }

    fn open_code(cx: &mut TestAppContext) -> (Entity<DiffView>, &mut VisualTestContext) {
        open(cx, Fake { changes: changed(1), rows: code_rows(), ..Fake::default() })
    }

    /// Just inside the left edge of a row's code, which is the start of its text.
    fn code_start(cx: &mut VisualTestContext, gutter: &'static str) -> Point<Pixels> {
        let bounds = cx.debug_bounds(gutter).unwrap_or_else(|| panic!("{gutter} is drawn"));
        point(bounds.right() + px(1.0), bounds.center().y)
    }

    /// Past the end of a row's text, at the right edge of `row` (or of its left half).
    fn code_end(cx: &mut VisualTestContext, row: &'static str, half: bool) -> Point<Pixels> {
        let bounds = cx.debug_bounds(row).unwrap_or_else(|| panic!("{row} is drawn"));
        point(if half { bounds.origin.x + bounds.size.width / 2.0 - px(2.0) } else { bounds.right() - px(2.0) }, bounds.center().y)
    }

    fn drag_text(cx: &mut VisualTestContext, from: Point<Pixels>, to: Point<Pixels>) {
        cx.simulate_mouse_down(from, MouseButton::Left, Modifiers::none());
        cx.simulate_mouse_move(to, Some(MouseButton::Left), Modifiers::none());
        cx.simulate_mouse_up(to, MouseButton::Left, Modifiers::none());
        cx.run_until_parked();
    }

    fn selected_code(view: &Entity<DiffView>, cx: &mut VisualTestContext) -> Option<String> {
        cx.read(|cx| view.read(cx).selected_code())
    }

    fn copy_chord(cx: &mut VisualTestContext) -> &'static str {
        if cx.update(|_, cx| cx.platform_info().is_mac()) { "cmd-c" } else { "ctrl-c" }
    }

    #[gpui::test]
    fn dragging_over_code_in_the_unified_layout_copies_only_the_code(cx: &mut TestAppContext) {
        let (view, cx) = open_code(cx);
        let (from, to) = (code_start(cx, "diff-gutter-1-1"), code_end(cx, "diff-row-4-4", false));
        drag_text(cx, from, to);
        assert_eq!(selected_code(&view, cx).as_deref(), Some("let a = 1;\nold_one\nold_two\nnew_one\n\tnew_two\ntail();"), "no line numbers, no markers, tabs kept");
        cx.read(|cx| assert!(view.read(cx).selection.is_none(), "text is not a line comment"));
        cx.write_to_clipboard(gpui::ClipboardItem::new_string("before".into()));
        let chord = copy_chord(cx);
        cx.simulate_keystrokes(chord);
        assert_eq!(cx.read_from_clipboard().and_then(|c| c.text()).as_deref(), Some("let a = 1;\nold_one\nold_two\nnew_one\n\tnew_two\ntail();"));
        cx.simulate_keystrokes("escape");
        cx.read(|cx| assert!(view.read(cx).text_selection.is_none(), "Escape drops it"));
    }

    /// t-whim4h90: the tint of a selected line paints under its code. The fill of a text selection belongs to the code, so it shows
    /// where the code paints.
    #[gpui::test]
    fn the_tint_of_a_selected_line_paints_under_its_code(cx: &mut TestAppContext) {
        let (view, cx) = open_code(cx);
        for split in [false, true] {
            if split {
                act(&view, cx, "diff.split", json!({}));
            }
            let (gutter, row) = if split { ("diff-gutter-1-2", "diff-pair-2-2") } else { ("diff-gutter-0-2", "diff-row-0-2") };
            let (from, to) = (code_start(cx, gutter), code_end(cx, row, false));
            drag_text(cx, from, to);
            view.update(cx, |v, cx| {
                let path = v.changes.as_ref().unwrap().files[0].path.clone();
                v.selection = Some(super::Selection { path, side: Side::Additions, anchor: 2, head: 2, dragging: false });
                cx.notify();
            });
            cx.run_until_parked();
            // The file list's selected row has the same tint.
            let at = cx.debug_bounds(gutter).unwrap().center().y;
            let painted = cx.update(|window, cx| {
                window.draw(cx).clear(cx);
                let (left, at) = (from.x.scale(window.scale_factor()), at.scale(window.scale_factor()));
                window.painted_quads().into_iter().filter(|q| q.bounds.right() > left && q.bounds.top() < at && q.bounds.bottom() > at).collect::<Vec<_>>()
            });
            // In the order they are drawn: overlapping fills may share an `order`.
            let place = |token: &str| {
                let fill: gpui::Background = crate::settings::color(token).into();
                painted.iter().rposition(|q| q.background == fill).unwrap_or_else(|| panic!("no {token} is painted, split: {split}"))
            };
            let (tint, code) = (place("row_selected"), place("selection"));
            assert!(tint < code, "split: {split}, the tint at {tint}, the code at {code}");
        }
    }

    #[gpui::test]
    fn a_selection_inside_one_line_copies_that_part(cx: &mut TestAppContext) {
        let (view, cx) = open_code(cx);
        let ix = cx.read(|cx| view.read(cx).items.iter().position(|i| *i == Item::Row(0, 0, 1)).unwrap());
        view.update(cx, |v, cx| {
            v.text_press(Item::Row(0, 0, 1), ix, Column::Unified, 4, cx);
            v.text_drag(Item::Row(0, 0, 1), ix, Column::Unified, 7, cx);
            v.end_text_drag(cx);
        });
        assert_eq!(selected_code(&view, cx).as_deref(), Some("one"));
        view.update(cx, |v, cx| {
            v.text_press(Item::Row(0, 0, 1), ix, Column::Unified, 7, cx);
            v.text_drag(Item::Row(0, 0, 1), ix, Column::Unified, 4, cx);
        });
        assert_eq!(selected_code(&view, cx).as_deref(), Some("one"), "backwards reads the same");
    }

    #[gpui::test]
    fn a_selection_in_the_split_layout_stays_on_the_side_it_started_on(cx: &mut TestAppContext) {
        let (view, cx) = open_code(cx);
        act(&view, cx, "diff.split", json!({}));
        cx.read(|cx| {
            let pairs: Vec<_> = view.read(cx).items.iter().filter(|i| matches!(i, Item::Pair(..))).cloned().collect();
            assert_eq!(pairs, [Item::Pair(0, 0, Some(0), Some(0)), Item::Pair(0, 0, Some(1), Some(3)), Item::Pair(0, 0, Some(2), Some(4)), Item::Pair(0, 0, Some(5), Some(5))]);
        });
        let (from, to) = (code_start(cx, "diff-gutter-0-1"), code_end(cx, "diff-pair-4-4", true));
        cx.simulate_mouse_down(from, MouseButton::Left, Modifiers::none());
        let other_side = code_end(cx, "diff-pair-2-2", false);
        cx.simulate_mouse_move(other_side, Some(MouseButton::Left), Modifiers::none());
        cx.read(|cx| {
            let sel = view.read(cx).text_selection.clone().unwrap();
            assert_eq!(sel.anchor, sel.head, "the other side's rows do not move the end");
        });
        cx.simulate_mouse_move(to, Some(MouseButton::Left), Modifiers::none());
        cx.simulate_mouse_up(to, MouseButton::Left, Modifiers::none());
        cx.run_until_parked();
        assert_eq!(selected_code(&view, cx).as_deref(), Some("let a = 1;\nold_one\nold_two\ntail();"));
        let (from, to) = (code_start(cx, "diff-gutter-1-1"), code_end(cx, "diff-pair-4-4", false));
        drag_text(cx, from, to);
        assert_eq!(selected_code(&view, cx).as_deref(), Some("let a = 1;\nnew_one\n\tnew_two\ntail();"));
    }

    #[gpui::test]
    fn a_press_without_a_drag_clears_the_selection_and_a_line_number_press_starts_a_line_selection(cx: &mut TestAppContext) {
        let (view, cx) = open_code(cx);
        let (from, to) = (code_start(cx, "diff-gutter-1-1"), code_end(cx, "diff-row-4-4", false));
        drag_text(cx, from, to);
        assert!(selected_code(&view, cx).is_some());
        cx.simulate_mouse_down(from, MouseButton::Left, Modifiers::none());
        cx.simulate_mouse_up(from, MouseButton::Left, Modifiers::none());
        cx.run_until_parked();
        assert_eq!(selected_code(&view, cx), None, "a click selects nothing");
        drag_text(cx, from, to);
        assert!(selected_code(&view, cx).is_some());
        let number = cx.debug_bounds("diff-gutter-4-4").unwrap().center();
        cx.simulate_mouse_down(number, MouseButton::Left, Modifiers::none());
        cx.read(|cx| {
            let v = view.read(cx);
            assert!(v.text_selection.is_none(), "the line numbers start a line selection instead");
            assert!(v.selection.as_ref().is_some_and(|s| s.dragging && s.span() == (4, 4)));
        });
        cx.simulate_mouse_up(number, MouseButton::Left, Modifiers::none());
    }

    #[gpui::test]
    fn the_copy_chord_with_nothing_selected_leaves_the_clipboard_alone(cx: &mut TestAppContext) {
        let (view, cx) = open_code(cx);
        view.update_in(cx, |v, window, cx| v.focus.focus(window, cx));
        cx.write_to_clipboard(gpui::ClipboardItem::new_string("before".into()));
        let chord = copy_chord(cx);
        cx.simulate_keystrokes(chord);
        assert_eq!(cx.read_from_clipboard().and_then(|c| c.text()).as_deref(), Some("before"));
        assert!(!view.update_in(cx, |v, _, cx| v.copy_text_selection(cx)));
    }

    #[gpui::test]
    fn a_press_on_a_wrapped_line_finds_the_character_on_the_visual_line_under_it(cx: &mut TestAppContext) {
        let (view, cx) = long_lines(cx);
        let row = cx.debug_bounds("diff-row-0-5").unwrap();
        assert!(row.size.height > crate::settings::z(20.0) * 2.0, "the line wraps onto several rows");
        let gutter = cx.debug_bounds("diff-gutter-0-5").unwrap();
        let offset = |cx: &mut VisualTestContext, y: Pixels| {
            cx.simulate_mouse_down(point(gutter.right() + px(1.0), y), MouseButton::Left, Modifiers::none());
            let at = cx.read(|cx| view.read(cx).text_selection.as_ref().map(|s| s.anchor.offset));
            cx.simulate_mouse_up(point(gutter.right() + px(1.0), y), MouseButton::Left, Modifiers::none());
            at
        };
        let line = crate::settings::z(20.0);
        let (first, second) = (offset(cx, row.origin.y + line * 0.5), offset(cx, row.origin.y + line * 1.5));
        assert_eq!(first, Some(0));
        assert!(second.is_some_and(|at| at > 0), "the second visual line starts later in the text: {second:?}");
    }

    #[gpui::test]
    fn a_press_without_wrapping_counts_the_sideways_scroll(cx: &mut TestAppContext) {
        let (view, cx) = long_lines(cx);
        act(&view, cx, "diff.wrap", json!({}));
        let at = |cx: &mut VisualTestContext| {
            let line = cx.debug_bounds("diff-line-0-5").unwrap();
            let position = point(cx.debug_bounds("diff-gutter-0-5").unwrap().right() + px(100.0), line.center().y);
            cx.simulate_mouse_down(position, MouseButton::Left, Modifiers::none());
            let offset = cx.read(|cx| view.read(cx).text_selection.as_ref().map(|s| s.anchor.offset)).unwrap();
            cx.simulate_mouse_up(position, MouseButton::Left, Modifiers::none());
            offset
        };
        let before = at(cx);
        scroll_over(cx, "diff-row-0-5", point(px(-60.0), px(0.0)));
        let after = at(cx);
        act(&view, cx, "diff.wrap", json!({}));
        assert!(before > 0 && after > before, "the same spot is further into the line once the code scrolled: {before} then {after}");
    }

    #[gpui::test]
    fn keys_step_through_files_and_isolate_shows_one_at_a_time(cx: &mut TestAppContext) {
        let (view, cx) = open(cx, Fake { changes: changed(3), ..Fake::default() });
        assert_eq!(act(&view, cx, "diff.next_file", json!({}))["file"], "src/f0001.rs");
        assert_eq!(act(&view, cx, "diff.next_file", json!({}))["file"], "src/f0002.rs");
        assert_eq!(act(&view, cx, "diff.next_file", json!({}))["file"], "src/f0002.rs", "the last file stays");
        assert_eq!(act(&view, cx, "diff.prev_file", json!({}))["file"], "src/f0001.rs");
        assert_eq!(act(&view, cx, "diff.isolate", json!({}))["isolate"], "src/f0001.rs");
        let headers = |view: &Entity<DiffView>, cx: &mut VisualTestContext| cx.read(|cx| view.read(cx).items.iter().filter(|i| matches!(i, Item::Header(_))).count());
        assert_eq!(headers(&view, cx), 1);
        assert_eq!(act(&view, cx, "diff.next_file", json!({}))["isolate"], "src/f0002.rs", "j shows the next file alone");
        assert_eq!(act(&view, cx, "diff.isolate", json!({}))["isolate"], serde_json::Value::Null);
        assert_eq!(headers(&view, cx), 3);
        assert!(view.update_in(cx, |v, window, cx| v.act("diff.nope", &json!({}), window, cx)).is_err());
    }

    #[gpui::test]
    fn a_new_target_reads_again_and_the_pane_is_told_to_keep_it(cx: &mut TestAppContext) {
        let mut changes = changed(1);
        changes.commits = vec![CommitInfo { id: "c2".into(), ..CommitInfo::default() }, CommitInfo { id: "c1".into(), ..CommitInfo::default() }];
        let fake = Fake { changes, ..Fake::default() };
        let targets = fake.targets.clone();
        let (view, cx) = open(cx, fake);
        let kept = Arc::new(Mutex::new(Vec::new()));
        let _keep = cx.update(|_, cx| {
            let kept = kept.clone();
            cx.subscribe(&view, move |_, event: &super::DiffEvent, _| {
                let super::DiffEvent::Keep(key, value) = event else { return };
                if *key == "target" {
                    kept.lock().unwrap().push(serde_json::from_value::<Target>(value.clone()).unwrap());
                }
            })
        });
        act(&view, cx, "diff.target", json!({ "base": "staged", "against": "refs/heads/x" }));
        let staged = Target { base: Base::Staged, against: None, commit: None, ..Target::default() };
        assert_eq!(targets.lock().unwrap().last(), Some(&staged), "against is only for branch");
        assert_eq!(act(&view, cx, "diff.prev_commit", json!({}))["target"]["commit"], "c2", "off a commit, [ shows the newest");
        assert_eq!(act(&view, cx, "diff.prev_commit", json!({}))["target"]["commit"], "c1");
        assert_eq!(act(&view, cx, "diff.prev_commit", json!({}))["target"]["commit"], "c1", "the oldest stays");
        assert_eq!(act(&view, cx, "diff.next_commit", json!({}))["target"]["commit"], "c2");
        let kept: Vec<Base> = kept.lock().unwrap().iter().map(|t| t.base).collect();
        assert_eq!(kept, [Base::Staged, Base::Commit, Base::Commit, Base::Commit], "each change once; the oldest staying is no change");
    }

    /// Three commits as the daemon lists them, newest first: c3, c2 (a merge), c1.
    fn three_commits() -> Changes {
        let commit = |id: &str, subject: &str, merge: bool| CommitInfo { id: id.into(), subject: subject.into(), author: "Sam".into(), merge, ..CommitInfo::default() };
        Changes { commits: vec![commit("c3", "docs: say how", false), commit("c2", "Merge branch 'parser'", true), commit("c1", "feat: retry once", false)], ..changed(2) }
    }

    fn click(cx: &mut VisualTestContext, selector: &'static str) {
        let at = cx.debug_bounds(selector).unwrap_or_else(|| panic!("{selector} is drawn")).center();
        cx.simulate_click(at, Modifiers::none());
        cx.run_until_parked();
    }

    /// t-hzqnupla: the branch's commits one at a time, from its first, with a way back to the branch as it was compared.
    #[gpui::test]
    fn the_commit_bar_steps_from_the_first_commit_to_the_last_and_back_to_the_branch(cx: &mut TestAppContext) {
        let fake = Fake { changes: three_commits(), ..Fake::default() };
        let targets = fake.targets.clone();
        let (view, cx) = open(cx, fake);
        let against = Some("refs/remotes/origin/dev".to_owned());
        act(&view, cx, "diff.target", json!({ "base": "branch", "against": against }));
        assert!(cx.debug_bounds("diff-commit-bar").is_none(), "the whole branch shows no commit bar");
        let shown = |view: &Entity<DiffView>, cx: &mut VisualTestContext| cx.read(|cx| (view.read(cx).target.commit.clone().unwrap(), view.read(cx).commit_position().unwrap()));

        click(cx, "diff-commits");
        assert_eq!(shown(&view, cx), ("c1".into(), "Commit 1 of 3".into()), "a review starts at the branch's first commit");
        assert_eq!(
            targets.lock().unwrap().last(),
            Some(&Target { base: Base::Commit, against: against.clone(), commit: Some("c1".into()), ..Target::default() }),
            "the daemon counts the commits from the same branch"
        );
        click(cx, "diff-commit-older");
        assert_eq!(shown(&view, cx).0, "c1", "nothing is older");
        click(cx, "diff-commit-newer");
        assert_eq!(shown(&view, cx), ("c2".into(), "Commit 2 of 3".into()));
        let state = act(&view, cx, "diff.next_commit", json!({}));
        assert_eq!((&state["commit"], &state["commits"]), (&json!(3), &json!(3)));
        click(cx, "diff-commit-newer");
        assert_eq!(shown(&view, cx).0, "c3", "nothing is newer");

        click(cx, "diff-whole-branch");
        assert_eq!(targets.lock().unwrap().last(), Some(&Target { base: Base::Branch, against, ..Target::default() }), "back to the same comparison");
        assert!(cx.debug_bounds("diff-commit-bar").is_none());
    }

    #[gpui::test]
    fn a_step_keeps_the_bar_and_the_rail_in_place_while_the_next_commit_is_read(cx: &mut TestAppContext) {
        let (view, cx) = open(cx, Fake { changes: three_commits(), ..Fake::default() });
        act(&view, cx, "diff.next_commit", json!({}));
        let place = |cx: &mut VisualTestContext| ["diff-commit-bar", "diff-rail-edge", "diff-wrap"].map(|s| cx.debug_bounds(s).unwrap_or_else(|| panic!("{s} is drawn")));
        let before = place(cx);
        view.update(cx, |v, cx| {
            v.step_commit(1, cx);
            // The answer of the step's own read counts as an old one, so the pane stays in between.
            v.read += 1;
        });
        cx.run_until_parked();
        cx.read(|cx| {
            let v = view.read(cx);
            assert!(v.changes.is_none());
            assert_eq!(v.commit_position().as_deref(), Some("Commit 2 of 3"));
        });
        assert_eq!(place(cx), before);
    }

    #[gpui::test]
    fn the_way_back_to_the_branch_stays_on_screen_in_a_narrow_pane(cx: &mut TestAppContext) {
        let mut changes = three_commits();
        changes.commits[1].subject = "Merge branch 'a-branch-with-a-long-name' into another one".into();
        let (view, cx) = open(cx, Fake { changes, ..Fake::default() });
        let width = px(440.0);
        cx.simulate_resize(gpui::size(width, px(600.0)));
        for _ in 0..2 {
            act(&view, cx, "diff.next_commit", json!({}));
        }
        assert_eq!(cx.read(|cx| view.read(cx).commit_position()).as_deref(), Some("Commit 2 of 3"));
        let back = cx.debug_bounds("diff-whole-branch").expect("the button is drawn");
        assert!(back.origin.x + back.size.width <= width, "{back:?}");
    }

    #[gpui::test]
    fn a_commit_of_the_overview_opens_its_own_diff(cx: &mut TestAppContext) {
        let (view, cx) = open(cx, Fake { changes: three_commits(), ..Fake::default() });
        act(&view, cx, "diff.overview", json!({}));
        click(cx, "diff-overview-commit-id-1");
        cx.read(|cx| {
            let v = view.read(cx);
            assert!(!v.overview, "the diff shows, not the page");
            assert_eq!(v.target.commit.as_deref(), Some("c2"));
        });
    }

    #[gpui::test]
    fn a_branch_with_no_commits_and_a_history_with_no_base_count_nothing(cx: &mut TestAppContext) {
        let (view, cx) = open(cx, Fake { changes: changed(1), ..Fake::default() });
        click(cx, "diff-commits");
        cx.read(|cx| assert_eq!(view.read(cx).target.base, Base::Branch, "there is no commit to step to"));

        let on_main = Changes { branch_available: false, ..three_commits() };
        view.update(cx, |v, cx| {
            v.read += 1;
            v.changes_read(v.read, Ok(on_main), cx);
            v.step_commit(1, cx);
            assert_eq!(v.target.commit.as_deref(), Some("c3"), "the newest of the history, which has no first commit here");
            assert_eq!(v.commit_position(), None);
        });
    }

    #[gpui::test]
    fn expand_reads_a_small_gap_whole_and_the_end_a_step_at_a_time(cx: &mut TestAppContext) {
        let fake = Fake { changes: changed(1), ..Fake::default() };
        let asked = fake.context.clone();
        let (view, cx) = open(cx, fake);
        assert_eq!(expands(&view, cx), [0, 1, 2], "above the first hunk, between them and after the last");
        view.update(cx, |v, cx| v.expand(0, 1, Step::All, cx));
        cx.run_until_parked();
        assert_eq!(asked.lock().unwrap().last(), Some(&("src/f0000.rs".to_owned(), 6, 8)));
        assert_eq!(expands(&view, cx), [0, 2], "a gap of at most 20 lines opens whole");
        assert_eq!(opened_in(&view, cx, 1), 3);
        view.update(cx, |v, cx| v.expand(0, 2, Step::All, cx));
        cx.run_until_parked();
        assert_eq!(asked.lock().unwrap().last(), Some(&("src/f0000.rs".to_owned(), 10, 9 + stream::MORE_LINES)));
        assert_eq!(expands(&view, cx), [0], "the file ended before the step did");
    }

    fn expands(view: &Entity<DiffView>, cx: &mut VisualTestContext) -> Vec<usize> {
        cx.read(|cx| view.read(cx).items.iter().filter_map(|i| if let Item::Expand(_, g) = i { Some(*g) } else { None }).collect())
    }

    fn opened_in(view: &Entity<DiffView>, cx: &mut VisualTestContext, gap: usize) -> usize {
        cx.read(|cx| view.read(cx).items.iter().filter(|i| matches!(i, Item::Opened(_, g, _) if *g == gap)).count())
    }

    /// The line numbers of the opened rows of `gap`, in the order the stream draws them, with `None` where the gap row sits.
    fn gap_layout(view: &Entity<DiffView>, cx: &mut VisualTestContext, gap: usize) -> Vec<Option<u32>> {
        cx.read(|cx| {
            let v = view.read(cx);
            v.items
                .iter()
                .filter_map(|i| match i {
                    Item::Expand(_, g) if *g == gap => Some(None),
                    Item::Opened(_, g, r) if *g == gap => v.expanded.get(&("src/f0000.rs".to_owned(), gap)).and_then(|o| o.rows.get(*r)).map(|row| Some(row.new_line)),
                    _ => None,
                })
                .collect()
        })
    }

    fn lines(range: std::ops::RangeInclusive<u32>) -> Vec<Option<u32>> {
        range.map(Some).collect()
    }

    /// A file of 200 lines with hunks at 50 and 100, so gap 0 hides 1-49, gap 1 hides 51-99 and gap 2 runs from 101
    /// to the end. The closure gives the line range the view last asked the daemon for.
    fn two_hunks(cx: &mut TestAppContext) -> (Entity<DiffView>, &mut VisualTestContext, impl Fn() -> Option<(u32, u32)> + use<>) {
        let fake = Fake { changes: changed(1), hunks: vec![("@@ -50 +50 @@", 50), ("@@ -100 +100 @@", 100)], file_end: 200, ..Fake::default() };
        let asked = fake.context.clone();
        let (view, cx) = open(cx, fake);
        (view, cx, move || asked.lock().unwrap().last().map(|(_, from, to)| (*from, *to)))
    }

    #[gpui::test]
    fn a_big_gap_opens_from_either_side_a_step_at_a_time_then_whole(cx: &mut TestAppContext) {
        let (view, cx, last_ask) = two_hunks(cx);
        // Gap 1 hides lines 51 to 99.
        view.update(cx, |v, cx| v.expand(0, 1, Step::Down, cx));
        cx.run_until_parked();
        assert_eq!(last_ask(), Some((51, 70)), "down reads the lines under the hunk above");
        let mut layout = lines(51..=70);
        layout.push(None);
        assert_eq!(gap_layout(&view, cx, 1), layout, "they sit before the gap row");
        let remaining = |cx: &mut VisualTestContext| {
            cx.read(|cx| {
                let v = view.read(cx);
                stream::gap_lines(&v.loaded["src/f0000.rs"].hunks, 1, v.expanded.get(&("src/f0000.rs".to_owned(), 1)))
            })
        };
        assert_eq!(remaining(cx), Some((71, 99)), "the count drops by 20");
        view.update(cx, |v, cx| v.expand(0, 1, Step::Up, cx));
        cx.run_until_parked();
        assert_eq!(last_ask(), Some((80, 99)), "up reads the lines over the hunk below");
        let mut layout = lines(51..=70);
        layout.push(None);
        layout.extend(lines(80..=99));
        assert_eq!(gap_layout(&view, cx, 1), layout, "they sit after the gap row");
        assert_eq!(remaining(cx), Some((71, 79)), "9 lines are left: one control opens them");
        view.update(cx, |v, cx| v.expand(0, 1, Step::All, cx));
        cx.run_until_parked();
        assert_eq!(last_ask(), Some((71, 79)), "show all asks for exactly the rest");
        assert_eq!(gap_layout(&view, cx, 1), lines(51..=99), "the gap row is gone and the lines run on");
    }

    #[gpui::test]
    fn the_leading_gap_opens_up_but_not_down_and_show_all_reads_the_rest(cx: &mut TestAppContext) {
        let (view, cx, last_ask) = two_hunks(cx);
        view.update(cx, |v, cx| v.expand(0, 0, Step::Down, cx));
        cx.run_until_parked();
        assert_eq!(last_ask(), None, "nothing sits above the first hunk to open down from");
        view.update(cx, |v, cx| v.expand(0, 0, Step::Up, cx));
        cx.run_until_parked();
        assert_eq!(last_ask(), Some((30, 49)));
        let mut layout = vec![None];
        layout.extend(lines(30..=49));
        assert_eq!(gap_layout(&view, cx, 0), layout);
        view.update(cx, |v, cx| v.expand(0, 0, Step::All, cx));
        cx.run_until_parked();
        assert_eq!(last_ask(), Some((1, 29)));
        assert_eq!(gap_layout(&view, cx, 0), lines(1..=49));
    }

    #[gpui::test]
    fn the_last_gap_keeps_stepping_by_twenty(cx: &mut TestAppContext) {
        let (view, cx, last_ask) = two_hunks(cx);
        for expected in [(101, 120), (121, 140)] {
            view.update(cx, |v, cx| v.expand(0, 2, Step::Down, cx));
            cx.run_until_parked();
            assert_eq!(last_ask(), Some(expected));
        }
        assert_eq!(gap_layout(&view, cx, 2), [lines(101..=140), vec![None]].concat());
    }

    #[gpui::test]
    fn split_pairs_the_sides_keeps_the_place_and_the_pane_keeps_it(cx: &mut TestAppContext) {
        let (view, cx) = open(cx, Fake { changes: changed(3), ..Fake::default() });
        let kept = Arc::new(Mutex::new(Vec::new()));
        let _keep = cx.update(|_, cx| {
            let kept = kept.clone();
            cx.subscribe(&view, move |_, event: &super::DiffEvent, _| {
                let super::DiffEvent::Keep(key, value) = event else { return };
                kept.lock().unwrap().push((key.to_string(), value.clone()));
            })
        });
        act(&view, cx, "diff.next_file", json!({}));
        assert_eq!(act(&view, cx, "diff.split", json!({}))["split"], true);
        cx.read(|cx| {
            let items = &view.read(cx).items;
            assert!(items.iter().any(|i| matches!(i, Item::Pair(..))) && !items.iter().any(|i| matches!(i, Item::Row(..))), "{items:?}");
        });
        assert_eq!(act(&view, cx, "diff.next_file", json!({}))["file"], "src/f0002.rs", "the keys still step from the same file");
        assert_eq!(act(&view, cx, "diff.split", json!({}))["split"], false);
        assert_eq!(*kept.lock().unwrap(), [("split".to_owned(), json!(true)), ("split".to_owned(), json!(false))]);
    }

    #[gpui::test]
    fn a_pane_saved_split_opens_split(cx: &mut TestAppContext) {
        cx.update(ktrlr_shell::init);
        let fake = Arc::new(Fake { changes: changed(1), ..Fake::default() });
        let (host, cx) = cx.add_window_view(|window, cx| Host(cx.new(|cx| DiffView::from_props(&json!({ "session": "s-1", "split": true }), fake, window, cx))));
        cx.run_until_parked();
        cx.read(|cx| assert!(host.read(cx).0.read(cx).items.iter().any(|i| matches!(i, Item::Pair(..)))));
    }

    #[gpui::test]
    fn search_finds_every_files_rows_steps_and_wraps(cx: &mut TestAppContext) {
        let (view, cx) = open(cx, Fake { changes: changed(3), ..Fake::default() });
        let found = act(&view, cx, "diff.search", json!({ "query": "FN A" }));
        assert_eq!((found["matches"].clone(), found["match"].clone()), (json!(0), json!(null)), "a capital makes it exact");
        let found = act(&view, cx, "diff.search", json!({ "query": "fn a" }));
        assert_eq!((found["matches"].clone(), found["match"].clone()), (json!(6), json!(1)), "two rows in each of three files");
        assert_eq!(act(&view, cx, "diff.search", json!({ "step": 1 }))["match"], 2);
        assert_eq!(act(&view, cx, "diff.search", json!({ "step": -1 }))["match"], 1);
        assert_eq!(act(&view, cx, "diff.search", json!({ "step": -1 }))["match"], 6, "back from the first wraps to the last");
        assert_eq!(act(&view, cx, "diff.split", json!({}))["matches"], 6, "a split stream finds the same rows");
        view.update(cx, |v, cx| v.refresh(cx));
        cx.run_until_parked();
        assert_eq!(act(&view, cx, "diff.search", json!({}))["match"], 6, "a read again keeps the match shown");
        act(&view, cx, "diff.fold", json!({}));
        assert_eq!(act(&view, cx, "diff.search", json!({}))["matches"], 4, "a folded file's rows are not searched");
        assert_eq!(act(&view, cx, "diff.search", json!({ "query": "" }))["matches"], 0);
    }

    #[gpui::test]
    fn search_reads_the_files_not_read_yet(cx: &mut TestAppContext) {
        let fake = Fake { changes: changed(450), ..Fake::default() };
        let asked = fake.asked.clone();
        let (view, cx) = open(cx, fake);
        assert_eq!(asked.lock().unwrap().len(), 1);
        act(&view, cx, "diff.search", json!({ "query": "fn" }));
        assert_eq!(act(&view, cx, "diff.search", json!({}))["matches"], 900);
        assert_eq!(asked.lock().unwrap().len(), 3, "each window once");
    }

    #[gpui::test]
    fn the_stream_and_the_keys_follow_the_rails_order(cx: &mut TestAppContext) {
        let mut changes = changed(0);
        changes.files = ["README.md", "src/a.rs"].map(|p| ChangedFile { path: p.into(), status: "modified".into(), ..ChangedFile::default() }).to_vec();
        let (view, cx) = open(cx, Fake { changes, ..Fake::default() });
        let first = cx.read(|cx| view.read(cx).items.first().cloned());
        assert_eq!(first, Some(Item::Header(1)), "src/ first, as the tree lists it");
        assert_eq!(act(&view, cx, "diff.next_file", json!({}))["file"], "README.md");
        view.update(cx, |v, cx| {
            v.tree = false;
            v.rebuild(cx);
        });
        assert_eq!(cx.read(|cx| view.read(cx).items.first().cloned()), Some(Item::Header(0)), "flat is the list's own order");
    }

    fn headers(view: &Entity<DiffView>, cx: &mut VisualTestContext) -> Vec<usize> {
        cx.read(|cx| view.read(cx).items.iter().filter_map(|i| if let Item::Header(f) = i { Some(*f) } else { None }).collect())
    }

    #[gpui::test]
    fn viewed_folds_the_file_goes_on_and_hide_viewed_leaves_it_out(cx: &mut TestAppContext) {
        let fake = Fake { changes: changed(3), ..Fake::default() };
        let marks = fake.marks.clone();
        let (view, cx) = open(cx, fake);
        let answer = act(&view, cx, "diff.viewed", json!({}));
        assert_eq!((answer["viewed"].clone(), answer["file"].clone()), (json!(1), json!("src/f0001.rs")), "the next file not viewed comes up");
        assert_eq!(marks.lock().unwrap().get("src/f0000.rs").map(String::as_str), Some("v1"), "the mark names the file's version");
        cx.read(|cx| assert!(view.read(cx).folded.contains("src/f0000.rs")));
        assert_eq!(act(&view, cx, "diff.hide_viewed", json!({}))["hide_viewed"], true);
        assert_eq!(headers(&view, cx), [1, 2]);
        assert_eq!(act(&view, cx, "diff.prev_file", json!({}))["file"], "src/f0001.rs", "the keys skip a hidden file");
        act(&view, cx, "diff.hide_viewed", json!({}));
        view.update(cx, |v, cx| v.toggle_viewed(0, cx)).unwrap();
        cx.run_until_parked();
        assert!(marks.lock().unwrap().is_empty(), "a second toggle clears the mark");
        cx.read(|cx| assert!(!view.read(cx).folded.contains("src/f0000.rs"), "and opens the file"));
    }

    #[gpui::test]
    fn a_mark_from_the_daemon_folds_once_and_a_new_version_is_not_viewed(cx: &mut TestAppContext) {
        let fake = Fake { changes: changed(2), ..Fake::default() };
        fake.marks.lock().unwrap().extend([("src/f0000.rs".to_owned(), "v1".to_owned()), ("src/f0001.rs".to_owned(), "old".to_owned())]);
        let (view, cx) = open(cx, fake);
        cx.read(|cx| {
            let v = view.read(cx);
            assert!(v.is_viewed("src/f0000.rs") && !v.is_viewed("src/f0001.rs"), "a mark at another version does not count");
            assert!(v.folded.contains("src/f0000.rs") && !v.folded.contains("src/f0001.rs"));
        });
        view.update(cx, |v, cx| v.toggle_fold(0, cx));
        view.update(cx, |v, cx| v.refresh(cx));
        cx.run_until_parked();
        cx.read(|cx| assert!(!view.read(cx).folded.contains("src/f0000.rs"), "a file the person opened again stays open"));
    }

    #[gpui::test]
    fn a_refused_mark_goes_back_and_says_why(cx: &mut TestAppContext) {
        let (view, cx) = open(cx, Fake { changes: changed(1), refuse_marks: true, ..Fake::default() });
        assert_eq!(act(&view, cx, "diff.viewed", json!({}))["viewed"], 1, "the mark shows at once");
        cx.read(|cx| {
            let v = view.read(cx);
            assert_eq!((v.viewed_paths().len(), v.viewed_error.as_deref()), (0, Some("the store is busy")), "and goes back when the daemon refuses it");
        });
    }

    /// One open review by claude on src/f0000.rs: a fresh comment on L5, a stale one on L9 (its quote is not what the rows read) and a file comment.
    fn reviewed(unseen: bool) -> ReviewState {
        let comment = |id: &str, kind: &str, line: u32, quote: &str, severity: &str| json!({ "id": id, "review": "rv-1", "kind": kind, "path": "src/f0000.rs", "start_side": "additions", "start_line": line, "end_side": "additions", "end_line": line, "quote": quote, "text": format!("text of {id}"), "severity": severity, "status": "open" });
        serde_json::from_value(json!({
            "unseen": unseen,
            "open": [{ "id": "rv-1", "author": "claude", "agent": "claude", "head": "abc1234", "summary": "Looks **mostly** fine.", "created_at": "2026-12-05T02:21:49.170000000Z", "comments": [
                comment("rc-9", "lines", 9, "+something else", "note"),
                comment("rc-5", "lines", 5, "+fn a() {}", "issue"),
                comment("rc-f", "file", 0, "", "suggestion"),
            ] }]
        }))
        .unwrap()
    }

    /// A reviewed diff, moved from the Overview it opens on to the stream, as a person does.
    fn open_reviewed(cx: &mut TestAppContext, unseen: bool) -> (Entity<DiffView>, &mut VisualTestContext, Fake) {
        let fake = Fake { changes: changed(2), reviews: Arc::new(Mutex::new(reviewed(unseen))), ..Fake::default() };
        let spare = fake.spare();
        let (view, cx) = open(cx, fake);
        view.update(cx, |v, cx| v.set_overview(false, cx));
        cx.run_until_parked();
        (view, cx, spare)
    }

    fn card_after(view: &Entity<DiffView>, cx: &mut VisualTestContext, anchor: Item) -> Option<String> {
        cx.read(|cx| {
            let v = view.read(cx);
            let at = v.items.iter().position(|i| *i == anchor)?;
            match v.items.get(at + 1) {
                Some(Item::Card(_, card)) => Some(v.cards[*card].comment.id.clone()),
                _ => None,
            }
        })
    }

    #[gpui::test]
    fn cards_sit_under_their_rows_and_a_card_whose_rows_changed_says_outdated(cx: &mut TestAppContext) {
        let (view, cx, _) = open_reviewed(cx, false);
        assert_eq!(card_after(&view, cx, Item::Header(0)).as_deref(), Some("rc-f"), "a file comment sits under the file header");
        assert_eq!(card_after(&view, cx, Item::Row(0, 0, 0)).as_deref(), Some("rc-5"));
        assert_eq!(card_after(&view, cx, Item::Row(0, 1, 0)).as_deref(), Some("rc-9"));
        assert_eq!(card_after(&view, cx, Item::Row(1, 0, 0)), None, "the other file has no comment");
        cx.read(|cx| {
            let v = view.read(cx);
            let outdated: Vec<(&str, bool)> = v.cards.iter().map(|c| (c.comment.id.as_str(), c.outdated)).collect();
            assert_eq!(outdated, [("rc-f", false), ("rc-5", false), ("rc-9", true)], "walk order: the file comment first, then by line");
            assert_eq!(v.items.first(), Some(&Item::Header(0)), "the files start the stream: the Overview is a page of its own");
        });
    }

    #[gpui::test]
    fn a_split_stream_puts_the_card_under_the_pair_with_its_row(cx: &mut TestAppContext) {
        let (view, cx, _) = open_reviewed(cx, false);
        act(&view, cx, "diff.split", json!({}));
        assert_eq!(card_after(&view, cx, Item::Pair(0, 0, None, Some(0))).as_deref(), Some("rc-5"));
    }

    #[gpui::test]
    fn another_comparison_draws_no_agent_cards_and_walk_says_why(cx: &mut TestAppContext) {
        let (view, cx, _) = open_reviewed(cx, false);
        act(&view, cx, "diff.target", json!({ "base": "staged" }));
        // The fake answers with the branch it was given; the pane asks for the staged one.
        view.update(cx, |v, cx| {
            v.changes.as_mut().unwrap().resolved.base = Base::Staged;
            v.rebuild(cx);
        });
        cx.read(|cx| {
            let v = view.read(cx);
            assert!(v.cards.is_empty() && !v.items.iter().any(|i| matches!(i, Item::Card(..))));
        });
        let err = view.update_in(cx, |v, window, cx| v.act("diff.walk", &json!({}), window, cx)).unwrap_err();
        assert!(err.contains("branch"), "{err}");
    }

    #[gpui::test]
    fn a_walk_goes_in_rail_order_dismisses_and_stops(cx: &mut TestAppContext) {
        let (view, cx, spare) = open_reviewed(cx, false);
        assert_eq!(act(&view, cx, "diff.walk", json!({}))["walk"], 1);
        assert_eq!(act(&view, cx, "diff.next_hunk", json!({}))["walk"], 2, "n is the next comment while walking");
        assert_eq!(act(&view, cx, "diff.next_comment", json!({}))["walk"], 3);
        assert_eq!(act(&view, cx, "diff.next_comment", json!({}))["walk"], 3, "the last stays");
        assert_eq!(act(&view, cx, "diff.prev_comment", json!({}))["walk"], 2);
        assert_eq!(act(&view, cx, "diff.stop_walk", json!({}))["walk"], serde_json::Value::Null);
        assert_eq!(act(&view, cx, "diff.next_hunk", json!({}))["walk"], serde_json::Value::Null, "n steps hunks again once the walk stopped");
        act(&view, cx, "diff.walk", json!({}));
        assert_eq!(act(&view, cx, "diff.next_comment", json!({}))["walk"], 2);
        let after = act(&view, cx, "diff.dismiss", json!({}));
        assert_eq!((after["walk"].clone(), after["comments"].clone()), (json!(2), json!(2)), "the next comment takes its place");
        assert_eq!(*spare.dismissed.lock().unwrap(), [Dismiss::Comment("rc-5".into())]);
        assert_eq!(act(&view, cx, "diff.dismiss", json!({}))["comments"], 1);
        assert_eq!(act(&view, cx, "diff.dismiss", json!({}))["walk"], serde_json::Value::Null, "the last dismiss ends the walk");
        assert!(view.update_in(cx, |v, window, cx| v.act("diff.dismiss", &json!({}), window, cx)).is_err(), "no walk, nothing to dismiss");
        cx.read(|cx| assert!(view.read(cx).items.iter().all(|i| !matches!(i, Item::Card(..))), "everything dismissed leaves no card"));
    }

    /// A card sits under the row it ends on: a walk shows that row too, so the comment is read next to its code.
    #[gpui::test]
    fn a_walk_scrolls_to_the_rows_a_comment_is_about(cx: &mut TestAppContext) {
        let (view, cx, _spare) = open_reviewed(cx, false);
        act(&view, cx, "diff.walk", json!({}));
        cx.read(|cx| {
            let v = view.read(cx);
            let mut line_cards = 0;
            for (at, card) in v.cards.iter().enumerate() {
                let Some(ix) = v.items.iter().position(|i| matches!(i, Item::Card(_, c) if *c == at)) else { continue };
                let start = v.walk_view_start(ix, at);
                assert!(v.items[start..ix].iter().all(|i| !matches!(i, Item::Header(_) | Item::Gap(_))), "never above the file's header: {at}");
                if card.comment.start_line > 0 && matches!(v.items[ix - 1], Item::Row(..) | Item::Pair(..) | Item::Opened(..)) {
                    line_cards += 1;
                    assert!(start < ix, "the rows of comment {at} come into view");
                }
            }
            assert!(line_cards > 0, "the fixture has a comment on rows");
        });
    }

    /// One agent comment on L9 of a file far down the stream, with a long text and a thread of answers: a tall card
    /// whose rows and neighbours a freshly opened pane has not measured yet.
    fn a_tall_card_far_down(file: usize) -> ReviewState {
        let path = format!("src/f{file:04}.rs");
        let long = (0..40).map(|n| format!("line {n} of a long comment")).collect::<Vec<_>>().join("\n\n");
        let reply = |id: &str, kind: &str| json!({ "id": id, "review": "rv-1", "parent": "rc-1", "kind": "lines", "path": path, "start_side": "additions", "start_line": 9, "end_side": "additions", "end_line": 9, "text": long, "status": "open", "author_kind": kind, "author": "claude", "agent": "claude" });
        serde_json::from_value(json!({
            "open": [{ "id": "rv-1", "author": "claude", "agent": "claude", "comments": [
                { "id": "rc-1", "review": "rv-1", "kind": "lines", "path": path, "start_side": "additions", "start_line": 9, "end_side": "additions", "end_line": 9, "quote": "+fn a() {}", "text": long, "severity": "issue", "status": "open" },
            ] }],
            "replies": [reply("rc-2", "human"), reply("rc-3", "agent")],
        }))
        .unwrap()
    }

    /// The first walk in a fresh pane shows the card's rows and the card under the sticky header, as a later step does.
    #[gpui::test]
    fn the_first_walk_lands_on_a_tall_card_it_has_not_measured_yet(cx: &mut TestAppContext) {
        let fake = Fake { changes: changed(40), reviews: Arc::new(Mutex::new(a_tall_card_far_down(30))), ..Fake::default() };
        let (view, cx) = open(cx, fake);
        view.update(cx, |v, cx| v.set_overview(false, cx));
        cx.run_until_parked();
        act(&view, cx, "diff.walk", json!({}));
        cx.run_until_parked();
        cx.read(|cx| {
            let v = view.read(cx);
            let card = v.items.iter().position(|i| matches!(i, Item::Card(..))).expect("the card is in the stream");
            let first = v.walk_view_start(card, 0);
            let viewport = v.list.viewport_bounds();
            let row = v.list.bounds_for_item(first).unwrap_or_else(|| panic!("the comment's rows are drawn: top is {:?}, rows start at {first}", v.list.logical_scroll_top()));
            assert!(row.top() >= viewport.top() + gpui::px(super::HEADER) - gpui::px(1.0), "the rows sit below the sticky header: {row:?} in {viewport:?}");
            assert!(row.top() < viewport.top() + gpui::px(super::HEADER) + gpui::px(40.0), "the rows start the view: {row:?} in {viewport:?}, top {:?}", v.list.logical_scroll_top());
            assert!(v.list.bounds_for_item(card).is_some_and(|b| b.top() < viewport.bottom()), "the card shows");
        });
    }

    #[gpui::test]
    fn dismissing_a_whole_review_sends_its_id(cx: &mut TestAppContext) {
        let (view, cx, spare) = open_reviewed(cx, false);
        view.update(cx, |v, cx| v.dismiss(Dismiss::Review("rv-1".into()), cx));
        cx.run_until_parked();
        assert_eq!(*spare.dismissed.lock().unwrap(), [Dismiss::Review("rv-1".into())]);
        cx.read(|cx| assert!(view.read(cx).reviews.as_ref().unwrap().open.is_empty()));
    }

    /// A pane restored with the window opens before the daemon answers. The daemon's next news (its connect) reads the
    /// reviews and the branch refs again, though neither changed.
    #[gpui::test]
    fn reviews_and_branch_refs_read_again_when_the_daemon_answers_after_the_pane_opened(cx: &mut TestAppContext) {
        let fake = Fake { changes: changed(2), reviews: Arc::new(Mutex::new(reviewed(false))), ..Fake::default() };
        *fake.no_daemon.lock().unwrap() = true;
        let spare = fake.spare();
        let (view, cx) = open(cx, fake);
        cx.read(|cx| {
            let v = view.read(cx);
            assert!(v.cards.is_empty(), "no daemon, no cards");
            assert_eq!((v.refs.len(), v.refs_failed), (0, true));
        });
        *spare.no_daemon.lock().unwrap() = false;
        view.update(cx, |v, cx| v.on_daemon_news(cx));
        cx.run_until_parked();
        cx.read(|cx| {
            let v = view.read(cx);
            assert_eq!((v.cards.len(), v.reviews_failed), (3, false), "the cards show once the daemon answers");
            assert_eq!((v.refs.clone(), v.refs_failed), (vec!["refs/remotes/origin/dev".to_owned()], false));
        });
    }

    /// t-olm826zd: a daemon that starts sends many events before it answers, and each one sent another read of all three.
    #[gpui::test]
    fn daemon_news_during_a_read_sends_no_second_one(cx: &mut TestAppContext) {
        let fake = Fake { changes: changed(2), ..Fake::default() };
        *fake.no_daemon.lock().unwrap() = true;
        let (targets, branch_reads, spare) = (fake.targets.clone(), fake.branch_reads.clone(), fake.spare());
        let (view, cx) = open(cx, fake);
        let reads = || (targets.lock().unwrap().len(), *branch_reads.lock().unwrap(), *spare.state_reads.lock().unwrap());
        let (changes, branches, reviews) = reads();
        *spare.no_daemon.lock().unwrap() = false;
        view.update(cx, |v, cx| {
            v.error = Some("the daemon closed the connection".into());
            for _ in 0..20 {
                v.on_daemon_news(cx);
            }
        });
        cx.run_until_parked();
        assert_eq!(reads(), (changes + 1, branches + 1, reviews + 1));
        cx.read(|cx| {
            let v = view.read(cx);
            assert_eq!((v.error.clone(), v.reviews_failed, v.refs_failed), (None, false, false));
        });
    }

    /// The daemon's connect can be the last news for a while. When it comes during a read that then fails, the pane reads once more.
    #[gpui::test]
    fn news_during_a_read_that_fails_reads_again(cx: &mut TestAppContext) {
        let fake = Fake { changes: changed(2), ..Fake::default() };
        *fake.no_daemon.lock().unwrap() = true;
        let (branch_reads, spare) = (fake.branch_reads.clone(), fake.spare());
        let (view, cx) = open(cx, fake);
        let reads = || (*branch_reads.lock().unwrap(), *spare.state_reads.lock().unwrap());
        let (branches, reviews) = reads();
        view.update(cx, |v, cx| {
            v.on_daemon_news(cx);
            v.on_daemon_news(cx);
        });
        cx.run_until_parked();
        assert_eq!(reads(), (branches + 2, reviews + 2), "the news held during the failed read, and none after it");
    }

    /// A change during a read is not lost: the pane reads once more when the answer is there.
    #[gpui::test]
    fn a_change_during_a_read_is_read_after_it(cx: &mut TestAppContext) {
        let fake = Fake { changes: changed(2), ..Fake::default() };
        let (targets, spare) = (fake.targets.clone(), fake.spare());
        let (view, cx) = open(cx, fake);
        view.update(cx, |v, _| v.session = "gap-read/session/s-1".into());
        let (changes, reviews) = (targets.lock().unwrap().len(), *spare.state_reads.lock().unwrap());
        view.update(cx, |v, cx| {
            for _ in 0..3 {
                crate::daemon::count_gap_for_test("gap-read");
                v.on_daemon_news(cx);
            }
        });
        cx.run_until_parked();
        assert_eq!((targets.lock().unwrap().len(), *spare.state_reads.lock().unwrap()), (changes + 2, reviews + 2));
    }

    /// A pane left open on a session the daemon removed reads its reviews once and stops: each daemon event would
    /// otherwise read again, fail the same way and log it.
    #[gpui::test]
    fn a_pane_on_a_gone_session_stops_reading_its_reviews(cx: &mut TestAppContext) {
        let fake = Fake { changes: changed(2), ..Fake::default() };
        *fake.session_gone.lock().unwrap() = true;
        let spare = fake.spare();
        let (view, cx) = open(cx, fake);
        let reads = *spare.state_reads.lock().unwrap();
        assert!(reads > 0, "the pane reads its reviews when it opens");
        view.update(cx, |v, cx| v.on_daemon_news(cx));
        cx.run_until_parked();
        assert_eq!(*spare.state_reads.lock().unwrap(), reads, "a gone session is not read again on the daemon's news");
    }

    #[gpui::test]
    fn opening_on_an_unseen_review_marks_it_seen_once(cx: &mut TestAppContext) {
        let (view, cx, spare) = open_reviewed(cx, true);
        assert_eq!(*spare.seen_calls.lock().unwrap(), 1);
        view.update(cx, |v, cx| v.on_review_changed(cx));
        cx.run_until_parked();
        assert_eq!(*spare.seen_calls.lock().unwrap(), 1, "the next read finds it seen");
    }

    /// `reviewed`, plus a draft of the person's: one comment on L5 of src/f0000.rs, written in the `against` comparison.
    fn drafted(against: serde_json::Value) -> ReviewState {
        let mut state = reviewed(false);
        state.draft = Some(
            serde_json::from_value(json!({ "id": "rv-d", "comments": [
                { "id": "rc-d1", "review": "rv-d", "kind": "lines", "path": "src/f0000.rs", "start_side": "additions", "start_line": 5, "end_side": "additions", "end_line": 5, "quote": "+fn a() {}", "version": "v1", "text": "mine", "status": "open", "target": against },
            ] }))
            .unwrap(),
        );
        state
    }

    fn type_into_composer(view: &Entity<DiffView>, cx: &mut VisualTestContext, text: &str) {
        view.update_in(cx, |v, window, cx| v.composer.as_ref().expect("a box is open").input.update(cx, |s, cx| s.set_value(text.to_owned(), window, cx)));
    }

    fn save_composer(view: &Entity<DiffView>, cx: &mut VisualTestContext) {
        view.update_in(cx, |v, window, cx| v.save_composer(window, cx));
        cx.run_until_parked();
    }

    /// The toasts the view asks the window for.
    fn toasts(view: &Entity<DiffView>, cx: &mut VisualTestContext) -> (Arc<Mutex<Vec<serde_json::Value>>>, gpui::Subscription) {
        let seen = Arc::new(Mutex::new(Vec::new()));
        let keep = cx.update(|_, cx| {
            let seen = seen.clone();
            cx.subscribe(view, move |_, event: &super::DiffEvent, _| {
                if let super::DiffEvent::Toast(notification) = event {
                    seen.lock().unwrap().push(notification.clone());
                }
            })
        });
        (seen, keep)
    }

    fn runs(view: &Entity<DiffView>, cx: &mut VisualTestContext) -> (Arc<Mutex<Vec<(&'static str, serde_json::Value)>>>, gpui::Subscription) {
        let seen = Arc::new(Mutex::new(Vec::new()));
        let keep = cx.update(|_, cx| {
            let seen = seen.clone();
            cx.subscribe(view, move |_, event: &super::DiffEvent, _| {
                if let super::DiffEvent::Run(name, args) = event {
                    seen.lock().unwrap().push((*name, args.clone()));
                }
            })
        });
        (seen, keep)
    }

    #[gpui::test]
    fn the_header_edit_button_opens_the_file_and_a_deleted_file_has_nothing_to_open(cx: &mut TestAppContext) {
        let mut changes = changed(2);
        changes.files[1].status = "deleted".into();
        let (view, cx) = open(cx, Fake { changes, ..Fake::default() });
        let (seen, _keep) = runs(&view, cx);
        let edit = |cx: &mut VisualTestContext, button: &'static str| {
            let bounds = cx.debug_bounds(button).expect("the header shows Edit");
            cx.simulate_click(bounds.center(), Modifiers::none());
        };
        edit(cx, "diff-edit-0");
        assert_eq!(*seen.lock().unwrap(), [("file.edit", json!({ "session": "s-1", "path": "src/f0000.rs" }))]);
        cx.read(|cx| assert!(!view.read(cx).folded.contains("src/f0000.rs"), "the click does not fold the file"));
        view.update(cx, |v, cx| v.reveal(1, cx));
        cx.run_until_parked();
        edit(cx, "diff-edit-1");
        assert_eq!(seen.lock().unwrap().len(), 1, "a deleted file's Edit fades and does nothing");
    }

    #[test]
    fn the_editor_opens_a_removed_row_at_the_nearest_new_line_below_it() {
        let row = |kind, old_line, new_line| Row { kind, old_line, new_line, text: String::new() };
        let rows = [row(RowKind::Context, 4, 4), row(RowKind::Deletion, 5, 0), row(RowKind::Deletion, 6, 0), row(RowKind::Addition, 0, 5), row(RowKind::Deletion, 7, 0)];
        assert_eq!([0, 1, 2, 3].map(|r| super::editor_line(&rows, r)), [4, 5, 5, 5]);
        assert_eq!(super::editor_line(&rows, 4), 6, "a removed row at the end of its hunk opens after the last line above it");
        assert_eq!(super::editor_line(&[row(RowKind::Deletion, 1, 0)], 0), 1, "a hunk with no new lines opens at the top");
    }

    fn items_under(view: &Entity<DiffView>, cx: &mut VisualTestContext, anchor: Item, n: usize) -> Vec<Item> {
        cx.read(|cx| {
            let v = view.read(cx);
            let at = v.items.iter().position(|i| *i == anchor).expect("the anchor is in the stream");
            v.items[at + 1..].iter().take(n).cloned().collect()
        })
    }

    #[gpui::test]
    fn a_lines_comment_goes_out_with_its_side_lines_version_and_target_and_shows_under_its_rows(cx: &mut TestAppContext) {
        let (view, cx, spare) = open_reviewed(cx, false);
        let opened = act(&view, cx, "diff.comment", json!({ "path": "src/f0000.rs", "line": 5, "end_line": 9 }));
        assert_eq!((opened["composer"].clone(), opened["draft"].clone()), (json!("lines"), json!(0)));
        assert!(spare.comments.lock().unwrap().is_empty(), "the box is open and nothing is written yet");
        assert!(items_under(&view, cx, Item::Row(0, 1, 0), 3).contains(&Item::Composer(0)), "the box sits under the last selected row");
        cx.read(|cx| assert!(view.read(cx).selection.as_ref().is_some_and(|s| s.span() == (5, 9) && s.side == Side::Additions)));
        save_composer(&view, cx);
        cx.read(|cx| assert_eq!(view.read(cx).composer.as_ref().and_then(|c| c.error.clone()).as_deref(), Some("Write a comment first.")));
        assert!(spare.comments.lock().unwrap().is_empty(), "an empty box is not saved");
        type_into_composer(&view, cx, "  use a better name  ");
        save_composer(&view, cx);
        let calls = spare.comments.lock().unwrap().clone();
        let write = CommentWrite::New {
            kind: CommentKind::Lines,
            path: Some("src/f0000.rs".into()),
            start: Some((Side::Additions, 5)),
            end: Some((Side::Additions, 9)),
            version: Some("v1".into()),
            text: "use a better name".into(),
        };
        assert_eq!(calls, [(Target::default(), write)]);
        cx.read(|cx| {
            let v = view.read(cx);
            assert!(v.composer.is_none() && v.selection.is_none(), "the box closes once the daemon has the comment");
            assert_eq!(v.drafts.len(), 1);
        });
        assert!(items_under(&view, cx, Item::Row(0, 1, 0), 3).contains(&Item::Draft(0, 0)), "the draft is a card under its rows");
        assert_eq!(act(&view, cx, "diff.walk", json!({}))["draft"], 1);
    }

    #[gpui::test]
    fn a_drag_over_the_line_numbers_selects_one_side_and_opens_the_box_on_release(cx: &mut TestAppContext) {
        let (view, cx, spare) = open_reviewed(cx, false);
        view.update_in(cx, |v, window, cx| {
            v.drag_start("src/f0000.rs", (Side::Additions, 5), window, cx);
            v.drag_over("src/f0000.rs", (Side::Deletions, 7), cx);
            v.drag_over("src/f0000.rs", (Side::Additions, 9), cx);
        });
        cx.read(|cx| {
            let sel = view.read(cx).selection.clone().unwrap();
            assert!(sel.dragging && sel.covers("src/f0000.rs", (Side::Additions, 7)) && !sel.covers("src/f0000.rs", (Side::Deletions, 7)));
            assert_eq!(sel.span(), (5, 9), "the other side is ignored");
        });
        view.update_in(cx, |v, window, cx| v.drag_end(window, cx));
        cx.read(|cx| match &view.read(cx).composer.as_ref().unwrap().purpose {
            super::Purpose::Lines { path, side, start, end, version } => assert_eq!((path.as_str(), *side, *start, *end, version.as_str()), ("src/f0000.rs", Side::Additions, 5, 9, "v1")),
            other => panic!("{other:?}"),
        });
        type_into_composer(&view, cx, "spans two hunks");
        save_composer(&view, cx);
        assert_eq!(spare.comments.lock().unwrap().len(), 1);
    }

    /// A box with words in it never stops a new selection: its words are saved as a draft, and the
    /// selection opens its own box.
    #[gpui::test]
    fn a_selection_while_a_box_has_text_saves_that_box_and_opens_its_own(cx: &mut TestAppContext) {
        let (view, cx, spare) = open_reviewed(cx, false);
        view.update_in(cx, |v, window, cx| v.reply_to("rc-9", window, cx)).unwrap();
        type_into_composer(&view, cx, "keep these words");
        view.update_in(cx, |v, window, cx| v.drag_start("src/f0000.rs", (Side::Additions, 5), window, cx));
        view.update_in(cx, |v, window, cx| v.drag_end(window, cx));
        cx.run_until_parked();
        assert_eq!(spare.comments.lock().unwrap()[0].1, CommentWrite::Reply { parent: "rc-9".into(), text: "keep these words".into() });
        cx.read(|cx| {
            let v = view.read(cx);
            assert!(matches!(&v.composer.as_ref().expect("the selection's box is open").purpose, super::Purpose::Lines { start: 5, end: 5, .. }));
            assert_eq!(v.drafts.len(), 1, "the saved box shows as a draft");
            assert!(v.review_error.is_none());
        });
    }

    #[gpui::test]
    fn c_comments_on_the_row_at_the_top_and_shift_c_on_the_file(cx: &mut TestAppContext) {
        let (view, cx, spare) = open_reviewed(cx, false);
        assert_eq!(act(&view, cx, "diff.comment", json!({}))["composer"], "lines");
        cx.read(|cx| match &view.read(cx).composer.as_ref().unwrap().purpose {
            super::Purpose::Lines { path, side, start, end, .. } => assert_eq!((path.as_str(), *side, *start, *end), ("src/f0000.rs", Side::Additions, 5, 5)),
            other => panic!("{other:?}"),
        });
        act(&view, cx, "diff.note", json!({ "text": "rename this file" }));
        cx.read(|cx| assert!(view.read(cx).composer.is_none(), "a note with text saves at once"));
        let calls = spare.comments.lock().unwrap().clone();
        assert_eq!(calls.len(), 1, "opening the file box closed the lines box unsaved");
        assert_eq!(calls[0].1, CommentWrite::New { kind: CommentKind::File, path: Some("src/f0000.rs".into()), start: None, end: None, version: Some("v1".into()), text: "rename this file".into() });
    }

    #[gpui::test]
    fn the_header_comment_button_opens_a_file_box_above_the_first_hunk(cx: &mut TestAppContext) {
        let (view, cx, spare) = open_reviewed(cx, false);
        let button = cx.debug_bounds("diff-file-comment-0").expect("the header has a comment button");
        cx.simulate_click(button.center(), Modifiers::none());
        cx.read(|cx| {
            let v = view.read(cx);
            assert!(matches!(&v.composer.as_ref().expect("a box is open").purpose, super::Purpose::File { path, .. } if path == "src/f0000.rs"));
            let at = |item: Item| v.items.iter().position(|i| *i == item).unwrap();
            assert!(at(Item::Header(0)) < at(Item::Composer(0)) && at(Item::Composer(0)) < at(Item::Hunk(0, 0)), "the box sits between the header and the first hunk: {:?}", v.items);
            assert!(!v.folded.contains("src/f0000.rs"), "the click does not fold the file");
        });
        type_into_composer(&view, cx, "split this file");
        save_composer(&view, cx);
        assert_eq!(
            spare.comments.lock().unwrap()[0].1,
            CommentWrite::New { kind: CommentKind::File, path: Some("src/f0000.rs".into()), start: None, end: None, version: Some("v1".into()), text: "split this file".into() }
        );
    }

    fn rows_to(last: u32) -> Vec<Row> {
        (1..=last).map(|n| Row { kind: RowKind::Addition, old_line: 0, new_line: n, text: format!("line {n}") }).collect()
    }

    /// Files of 300 rows each, with the stream at row 200 of the first one.
    fn open_far_down(cx: &mut TestAppContext, files: usize) -> (Entity<DiffView>, &mut VisualTestContext, Fake) {
        let fake = Fake { changes: changed(files), rows: rows_to(300), ..Fake::default() };
        let spare = fake.spare();
        let (view, cx) = open(cx, fake);
        scroll_to_row(&view, cx, 200);
        (view, cx, spare)
    }

    /// As `open_far_down`, with an agent comment on the second file for a walk.
    fn open_far_down_with_a_card(cx: &mut TestAppContext) -> (Entity<DiffView>, &mut VisualTestContext) {
        let fake = Fake { changes: changed(2), rows: rows_to(300), reviews: Arc::new(Mutex::new(a_tall_card_far_down(1))), ..Fake::default() };
        let (view, cx) = open(cx, fake);
        view.update(cx, |v, cx| v.set_overview(false, cx));
        cx.run_until_parked();
        scroll_to_row(&view, cx, 200);
        (view, cx)
    }

    /// The last line of the first file that shows whole, from line 200 on.
    fn last_row_in_view(view: &Entity<DiffView>, cx: &mut VisualTestContext) -> u32 {
        cx.read(|cx| {
            let v = view.read(cx);
            let bottom = v.list.viewport_bounds().bottom();
            (200..300).take_while(|&line| v.list.bounds_for_item(v.row_item(0, (Side::Additions, line)).unwrap()).is_some_and(|b| b.bottom() <= bottom)).last().unwrap()
        })
    }

    fn scroll_to_row(view: &Entity<DiffView>, cx: &mut VisualTestContext, line: u32) {
        view.update(cx, |v, cx| {
            let item_ix = v.row_item(0, (Side::Additions, line)).expect("the row is in the stream");
            v.list.scroll_to(gpui::ListOffset { item_ix, offset_in_item: px(5.0) });
            cx.notify();
        });
        cx.run_until_parked();
    }

    /// The item at the top of the stream and how far into it the view starts.
    fn reading(view: &Entity<DiffView>, cx: &mut VisualTestContext) -> (Item, Pixels) {
        cx.read(|cx| {
            let v = view.read(cx);
            let top = v.list.logical_scroll_top();
            (v.items[top.item_ix].clone(), top.offset_in_item)
        })
    }

    #[track_caller]
    fn assert_box_ready(view: &Entity<DiffView>, cx: &mut VisualTestContext) {
        let input = cx.debug_bounds("diff-composer-input").expect("the comment box is drawn");
        let save = cx.debug_bounds("diff-composer-actions").expect("its buttons are drawn");
        view.update_in(cx, |v, window, cx| {
            let viewport = v.list.viewport_bounds();
            assert!(input.top() >= viewport.top() + crate::settings::z(super::HEADER), "the box is below the sticky header: {input:?} in {viewport:?}");
            assert!(save.bottom() <= viewport.bottom(), "the whole box shows: {save:?} in {viewport:?}");
            assert!(v.typing(window, cx), "the box has the keyboard");
        });
    }

    #[gpui::test]
    fn the_sticky_headers_comment_button_brings_the_box_into_view_and_cancel_goes_back(cx: &mut TestAppContext) {
        let (view, cx, _) = open_far_down(cx, 2);
        let before = reading(&view, cx);
        assert_eq!(before, (Item::Row(0, 0, 199), px(5.0)));
        click(cx, "diff-sticky-comment-0");
        assert_box_ready(&view, cx);
        assert!(view.update_in(cx, |v, window, cx| v.escape_typing(window, cx)));
        cx.run_until_parked();
        assert_eq!(reading(&view, cx), before, "Esc goes back to the line");
        act(&view, cx, "diff.note", json!({}));
        assert_box_ready(&view, cx);
        view.update_in(cx, |v, window, cx| v.close_composer(window, cx));
        cx.run_until_parked();
        assert_eq!(reading(&view, cx), before, "Cancel goes back to the line");
    }

    #[gpui::test]
    fn saving_a_file_comment_goes_back_to_the_line(cx: &mut TestAppContext) {
        let (view, cx, spare) = open_far_down(cx, 2);
        let before = reading(&view, cx);
        click(cx, "diff-sticky-comment-0");
        type_into_composer(&view, cx, "split this file");
        save_composer(&view, cx);
        assert_eq!(spare.comments.lock().unwrap().len(), 1);
        cx.read(|cx| assert!(view.read(cx).composer.is_none() && view.read(cx).items.contains(&Item::Draft(0, 0))));
        assert_eq!(reading(&view, cx), before);
    }

    #[gpui::test]
    fn a_scroll_of_the_persons_own_while_the_box_is_open_stays(cx: &mut TestAppContext) {
        let (view, cx) = open_far_down_with_a_card(cx);
        click(cx, "diff-sticky-comment-0");
        scroll_over(cx, "diff-composer-input", point(px(0.0), px(-700.0)));
        let there = reading(&view, cx);
        view.update_in(cx, |v, window, cx| v.close_composer(window, cx));
        cx.run_until_parked();
        assert_eq!(reading(&view, cx), there, "a wheel");

        scroll_to_row(&view, cx, 200);
        act(&view, cx, "diff.note", json!({}));
        act(&view, cx, "diff.next_file", json!({}));
        let there = reading(&view, cx);
        assert_eq!(there.0, Item::Header(1));
        view.update_in(cx, |v, window, cx| v.close_composer(window, cx));
        cx.run_until_parked();
        assert_eq!(reading(&view, cx), there, "a step to another file");

        act(&view, cx, "diff.walk", json!({}));
        for step in ["hunk", "match", "comment", "drag"] {
            scroll_to_row(&view, cx, 200);
            let before = reading(&view, cx);
            act(&view, cx, "diff.note", json!({ "path": "src/f0000.rs" }));
            assert_box_ready(&view, cx);
            view.update_in(cx, |v, window, cx| match step {
                "hunk" => {
                    v.step_hunk(1, cx);
                    v.step_hunk(1, cx);
                }
                "match" => v.set_query("line 250".into(), cx),
                "comment" => v.step_walk(1, cx),
                _ => v.drag_start("src/f0000.rs", (Side::Additions, 5), window, cx),
            });
            cx.run_until_parked();
            let there = reading(&view, cx);
            assert_ne!(there, before, "{step}");
            view.update_in(cx, |v, window, cx| v.close_composer(window, cx));
            cx.run_until_parked();
            assert_eq!(reading(&view, cx), there, "{step}");
        }
    }

    #[gpui::test]
    fn a_box_that_replaces_another_still_returns_to_the_line(cx: &mut TestAppContext) {
        let (view, cx, _) = open_far_down(cx, 2);
        let before = reading(&view, cx);
        for end in ["cancel", "save"] {
            click(cx, "diff-sticky-comment-0");
            assert_box_ready(&view, cx);
            act(&view, cx, "diff.comment", json!({ "path": "src/f0000.rs", "line": 10 }));
            assert_box_ready(&view, cx);
            if end == "save" {
                type_into_composer(&view, cx, "rename this");
                save_composer(&view, cx);
            } else {
                view.update_in(cx, |v, window, cx| v.close_composer(window, cx));
                cx.run_until_parked();
            }
            assert_eq!(reading(&view, cx), before, "{end}");
        }
    }

    /// The change list as it is once the agent adds a file that sorts before the others.
    fn read_with_an_earlier_file(view: &Entity<DiffView>, cx: &mut VisualTestContext, files: usize) {
        view.update(cx, |v, cx| {
            let mut next = changed(files);
            next.files.insert(0, ChangedFile { path: "src/a_new.rs".into(), status: "added".into(), ..ChangedFile::default() });
            let read = v.read;
            v.changes_read(read, Ok(next), cx);
        });
        cx.run_until_parked();
    }

    #[gpui::test]
    fn an_earlier_file_that_joins_the_diff_leaves_the_person_at_their_line(cx: &mut TestAppContext) {
        let (view, cx, _) = open_far_down(cx, 2);
        read_with_an_earlier_file(&view, cx, 2);
        assert_eq!(reading(&view, cx), (Item::Row(1, 0, 199), px(5.0)), "with no box open");
    }

    #[gpui::test]
    fn cancel_finds_the_line_after_an_earlier_file_joins_the_diff(cx: &mut TestAppContext) {
        let (view, cx, _) = open_far_down(cx, 2);
        click(cx, "diff-sticky-comment-0");
        assert_box_ready(&view, cx);
        read_with_an_earlier_file(&view, cx, 2);
        view.update_in(cx, |v, window, cx| v.close_composer(window, cx));
        cx.run_until_parked();
        assert_eq!(reading(&view, cx), (Item::Row(1, 0, 199), px(5.0)));
    }

    #[gpui::test]
    fn a_read_between_the_frames_of_a_reveal_does_not_move_a_box_in_view(cx: &mut TestAppContext) {
        let (view, cx, _) = open_far_down(cx, 2);
        let before = reading(&view, cx);
        view.update_in(cx, |v, window, cx| {
            v.act("diff.comment", &json!({ "path": "src/f0000.rs", "line": 205 }), window, cx).unwrap();
            v.settle_box(cx);
            v.rebuild(cx);
        });
        cx.run_until_parked();
        assert_box_ready(&view, cx);
        assert_eq!(reading(&view, cx), before);
    }

    #[gpui::test]
    fn a_scripts_comment_that_fails_to_save_brings_its_box_into_view(cx: &mut TestAppContext) {
        let fake = Fake { changes: changed(2), rows: rows_to(300), comment_error: Some("the store is busy".into()), ..Fake::default() };
        let (view, cx) = open(cx, fake);
        scroll_to_row(&view, cx, 200);
        let before = reading(&view, cx);
        act(&view, cx, "diff.note", json!({ "text": "from a script" }));
        cx.read(|cx| assert_eq!(view.read(cx).composer.as_ref().and_then(|c| c.error.as_deref()), Some("the store is busy")));
        assert_box_ready(&view, cx);
        view.update_in(cx, |v, window, cx| v.close_composer(window, cx));
        cx.run_until_parked();
        assert_eq!(reading(&view, cx), before);
    }

    #[gpui::test]
    fn a_box_opened_during_a_walk_stays_clear_of_the_walks_bar(cx: &mut TestAppContext) {
        let (view, cx) = open_far_down_with_a_card(cx);
        act(&view, cx, "diff.walk", json!({}));
        scroll_to_row(&view, cx, 200);
        let line = last_row_in_view(&view, cx);
        act(&view, cx, "diff.comment", json!({ "path": "src/f0000.rs", "line": line }));
        assert_box_ready(&view, cx);
        let bar = cx.debug_bounds("diff-walk-bar").expect("the walk's bar is drawn");
        let save = cx.debug_bounds("diff-composer-actions").unwrap();
        assert!(save.bottom() <= bar.top(), "{save:?} over {bar:?}");
    }

    #[gpui::test]
    fn the_button_shows_the_open_box_again_and_keeps_its_draft(cx: &mut TestAppContext) {
        let (view, cx, _) = open_far_down(cx, 2);
        click(cx, "diff-sticky-comment-0");
        type_into_composer(&view, cx, "half a thought");
        scroll_over(cx, "diff-composer-input", point(px(0.0), px(-2_000.0)));
        let before = reading(&view, cx);
        click(cx, "diff-sticky-comment-0");
        assert_box_ready(&view, cx);
        cx.read(|cx| assert_eq!(view.read(cx).composer.as_ref().unwrap().input.read(cx).value().to_string(), "half a thought"));
        view.update_in(cx, |v, window, cx| v.close_composer(window, cx));
        cx.run_until_parked();
        assert_eq!(reading(&view, cx), before);
    }

    #[gpui::test]
    fn a_box_in_view_opens_without_moving_the_stream(cx: &mut TestAppContext) {
        let (view, cx, _) = open_far_down(cx, 2);
        view.update(cx, |v, cx| v.reveal(0, cx));
        cx.run_until_parked();
        let before = reading(&view, cx);
        click(cx, "diff-sticky-comment-0");
        assert_box_ready(&view, cx);
        assert_eq!(reading(&view, cx), before);
        scroll_to_row(&view, cx, 200);
        let before = reading(&view, cx);
        act(&view, cx, "diff.comment", json!({ "path": "src/f0000.rs", "line": 205 }));
        assert_box_ready(&view, cx);
        assert_eq!(reading(&view, cx), before);
    }

    #[gpui::test]
    fn a_file_box_comes_into_view_split_folded_binary_and_unread(cx: &mut TestAppContext) {
        let (view, cx, _) = open_far_down(cx, 3);
        act(&view, cx, "diff.split", json!({}));
        let before = reading(&view, cx);
        assert!(matches!(before.0, Item::Pair(..)));
        click(cx, "diff-sticky-comment-0");
        assert_box_ready(&view, cx);
        view.update_in(cx, |v, window, cx| v.close_composer(window, cx));
        cx.run_until_parked();
        assert_eq!(reading(&view, cx), before, "split");

        for state in ["folded", "binary", "unread"] {
            view.update(cx, |v, cx| {
                let path = "src/f0002.rs".to_owned();
                match state {
                    "folded" => _ = v.folded.insert(path),
                    "binary" => v.loaded.get_mut(&path).unwrap().state = "binary".into(),
                    _ => _ = v.loaded.remove(&path),
                }
                v.rebuild(cx);
            });
            cx.run_until_parked();
            act(&view, cx, "diff.note", json!({ "path": "src/f0002.rs" }));
            assert_box_ready(&view, cx);
            cx.read(|cx| assert!(!view.read(cx).folded.contains("src/f0002.rs"), "{state}"));
            view.update_in(cx, |v, window, cx| v.close_composer(window, cx));
            cx.run_until_parked();
            assert_eq!(reading(&view, cx), before, "{state}");
        }
    }

    #[gpui::test]
    fn a_box_on_lines_comes_into_view_from_both_directions(cx: &mut TestAppContext) {
        let (view, cx, _) = open_far_down(cx, 2);
        let before = reading(&view, cx);
        for line in [10, 290] {
            act(&view, cx, "diff.comment", json!({ "path": "src/f0000.rs", "line": line }));
            assert_box_ready(&view, cx);
            view.update_in(cx, |v, window, cx| v.close_composer(window, cx));
            cx.run_until_parked();
            assert_eq!(reading(&view, cx), before, "line {line}");
        }
        // The last row on screen has no room under it for the box.
        let last = last_row_in_view(&view, cx);
        act(&view, cx, "diff.comment", json!({ "path": "src/f0000.rs", "line": last }));
        assert_box_ready(&view, cx);
        view.update(cx, |v, cx| {
            v.folded.insert("src/f0001.rs".into());
            v.rebuild(cx);
        });
        act(&view, cx, "diff.comment", json!({ "path": "src/f0001.rs", "line": 150 }));
        assert_box_ready(&view, cx);
    }

    #[gpui::test]
    fn editing_a_draft_and_replying_under_a_tall_card_bring_the_box_into_view(cx: &mut TestAppContext) {
        let fake = Fake { changes: changed(40), reviews: Arc::new(Mutex::new(a_tall_card_far_down(30))), ..Fake::default() };
        let (view, cx) = open(cx, fake);
        view.update(cx, |v, cx| v.set_overview(false, cx));
        cx.run_until_parked();
        act(&view, cx, "diff.reply", json!({ "comment": "rc-1" }));
        assert_box_ready(&view, cx);
        view.update_in(cx, |v, window, cx| v.close_composer(window, cx));
        cx.run_until_parked();

        act(&view, cx, "diff.note", json!({ "path": "src/f0035.rs", "text": "rename this" }));
        let id = cx.read(|cx| view.read(cx).drafts.iter().find(|c| c.text == "rename this").unwrap().id.clone());
        let before = reading(&view, cx);
        view.update_in(cx, |v, window, cx| v.edit_draft(&id, window, cx)).unwrap();
        cx.run_until_parked();
        assert_box_ready(&view, cx);
        view.update_in(cx, |v, window, cx| v.close_composer(window, cx));
        cx.run_until_parked();
        assert_eq!(reading(&view, cx), before);
    }

    /// An agent's `diff.note` with `text` saves at once: the person reading the diff sees nothing move.
    #[gpui::test]
    fn a_comment_saved_from_a_script_does_not_move_the_stream(cx: &mut TestAppContext) {
        let (view, cx, spare) = open_far_down(cx, 2);
        let before = reading(&view, cx);
        view.update_in(cx, |v, window, cx| v.act("diff.note", &json!({ "text": "from a script" }), window, cx)).unwrap();
        cx.update(|window, cx| window.draw(cx).clear(cx));
        assert_eq!(reading(&view, cx), before, "also while the save runs");
        cx.run_until_parked();
        assert_eq!(spare.comments.lock().unwrap().len(), 1);
        assert_eq!(reading(&view, cx), before);
    }

    fn copied(cx: &mut VisualTestContext) -> Option<String> {
        cx.read_from_clipboard().and_then(|item| item.text())
    }

    #[gpui::test]
    fn the_file_menu_copies_the_name_and_both_paths_from_the_header_and_the_list(cx: &mut TestAppContext) {
        let mut changes = changed(3);
        changes.files[1] = ChangedFile { path: "src/new/mod.rs".into(), old_path: Some("src/old.rs".into()), status: "renamed".into(), ..ChangedFile::default() };
        changes.files[2].status = "deleted".into();
        (changes.machine, changes.root) = ("box".into(), "/w/app".into());
        let (view, cx) = open(cx, Fake { changes, ..Fake::default() });
        let (seen, _keep) = toasts(&view, cx);
        for (row, name, relative) in [("diff-rail-1", "mod.rs", "src/new/mod.rs"), ("diff-rail-2", "f0002.rs", "src/f0002.rs"), ("diff-sticky-1", "mod.rs", "src/new/mod.rs")] {
            let at = cx.debug_bounds(row).unwrap_or_else(|| panic!("{row} is drawn")).center();
            let absolute = format!("box:/w/app/{relative}");
            for (id, text, said) in [("copy-name", name, "Copied the file name"), ("copy-relative-path", relative, "Copied the relative path"), ("copy-path", absolute.as_str(), "Copied the path")] {
                cx.simulate_mouse_down(at, MouseButton::Right, Modifiers::none());
                view.update_in(cx, |v, window, cx| {
                    let file = v.menu_file().expect("a right-click opens the menu");
                    assert!(v.file_menu_entries(file).iter().any(|e| matches!(e, ui::MenuEntry::Item { id: entry, .. } if entry == id)), "{row}: {id}");
                    v.pick_file_menu(id, window, cx);
                });
                assert_eq!(copied(cx).as_deref(), Some(text), "{row}");
                assert_eq!(seen.lock().unwrap().last().unwrap()["title"], said);
            }
        }
    }

    #[gpui::test]
    fn an_open_file_menu_stays_with_its_file_when_the_list_changes(cx: &mut TestAppContext) {
        let (view, cx) = open(cx, Fake { changes: changed(3), ..Fake::default() });
        let menu_at = ui::MenuAt::Pointer(point(px(10.0), px(10.0)));
        view.update(cx, |v, cx| v.open_file_menu(1, menu_at, cx));
        read_with_an_earlier_file(&view, cx, 3);
        view.update_in(cx, |v, window, cx| v.pick_file_menu("copy-relative-path", window, cx));
        assert_eq!(copied(cx).as_deref(), Some("src/f0001.rs"));

        view.update(cx, |v, cx| v.open_file_menu(3, menu_at, cx));
        read_with_an_earlier_file(&view, cx, 2);
        cx.read(|cx| assert!(view.read(cx).file_menu.is_none(), "the menu closes when its file leaves the diff"));
    }

    #[gpui::test]
    fn copy_path_fades_when_an_older_daemon_does_not_give_the_root(cx: &mut TestAppContext) {
        let (view, cx) = open(cx, Fake { changes: changed(1), ..Fake::default() });
        cx.read(|cx| {
            let entries = view.read(cx).file_menu_entries(0);
            assert!(matches!(entries.last(), Some(ui::MenuEntry::Disabled { label, .. }) if label == "Copy path"), "{entries:?}");
            assert!(entries.iter().any(|e| matches!(e, ui::MenuEntry::Item { label, .. } if label == "Copy relative path")));
        });
    }

    /// A binary file has no text diff and so no version; a folded one is not read. Both still take a file comment.
    #[gpui::test]
    fn right_click_on_a_header_opens_its_menu_and_a_file_without_a_text_diff_takes_a_comment(cx: &mut TestAppContext) {
        let mut changes = changed(2);
        changes.files[1].status = "deleted".into();
        let fake = Fake { changes, reviews: Arc::new(Mutex::new(reviewed(false))), ..Fake::default() };
        let spare = fake.spare();
        let (view, cx) = open(cx, fake);
        view.update(cx, |v, cx| {
            v.loaded.get_mut("src/f0001.rs").expect("the second file is read").version.clear();
            v.toggle_fold(1, cx);
            v.reveal(1, cx);
        });
        cx.run_until_parked();
        let header = cx.debug_bounds("diff-file-1").expect("the second file's header shows");
        cx.simulate_mouse_down(header.center(), MouseButton::Right, Modifiers::none());
        cx.read(|cx| {
            let v = view.read(cx);
            assert!(matches!(&v.file_menu, Some(super::FileMenu { path, at: ui::MenuAt::Pointer(_) }) if path == "src/f0001.rs"), "a right-click opens the menu at the pointer");
            assert!(v.folded.contains("src/f0001.rs"), "a right-click does not unfold");
            let entries = v.file_menu_entries(1);
            assert!(matches!(&entries[0], ui::MenuEntry::Item { id, .. } if id == "comment"), "{entries:?}");
            assert!(matches!(&entries[1], ui::MenuEntry::Disabled { label, .. } if label == "Open in editor"), "a deleted file has nothing to open: {entries:?}");
            assert!(matches!(&entries[2], ui::MenuEntry::Disabled { label, .. } if label == "Viewed"), "no version, nothing to mark: {entries:?}");
        });
        view.update_in(cx, |v, window, cx| v.pick_file_menu("comment", window, cx));
        cx.read(|cx| {
            let v = view.read(cx);
            assert!(v.file_menu.is_none() && !v.folded.contains("src/f0001.rs"), "the pick closes the menu and opens the file");
            assert_eq!(v.composer.as_ref().map(|c| c.purpose.clone()), Some(super::Purpose::File { path: "src/f0001.rs".into(), version: String::new() }));
        });
        type_into_composer(&view, cx, "this file is still imported");
        save_composer(&view, cx);
        assert_eq!(
            spare.comments.lock().unwrap()[0].1,
            CommentWrite::New { kind: CommentKind::File, path: Some("src/f0001.rs".into()), start: None, end: None, version: None, text: "this file is still imported".into() }
        );
    }

    #[gpui::test]
    fn the_file_menu_takes_arrows_and_enter(cx: &mut TestAppContext) {
        let (view, cx, _) = open_reviewed(cx, false);
        let button = cx.debug_bounds("diff-file-menu-0").expect("the header has a menu button");
        cx.simulate_click(button.center(), Modifiers::none());
        cx.simulate_keystrokes("down enter");
        cx.read(|cx| {
            let v = view.read(cx);
            assert!(v.file_menu.is_none(), "a pick closes the menu");
            assert!(matches!(v.composer.as_ref().map(|c| &c.purpose), Some(super::Purpose::File { path, .. }) if path == "src/f0000.rs"), "Down then Enter picks the first item, Comment on file");
        });
    }

    #[gpui::test]
    fn the_file_menu_hangs_from_its_button_and_esc_closes_it(cx: &mut TestAppContext) {
        let (view, cx, _) = open_reviewed(cx, false);
        let button = cx.debug_bounds("diff-file-menu-0").expect("the header has a menu button");
        cx.simulate_click(button.center(), Modifiers::none());
        cx.read(|cx| assert!(matches!(&view.read(cx).file_menu, Some(super::FileMenu { path, at: ui::MenuAt::Below(_) }) if path == "src/f0000.rs"), "the menu hangs from ⋮"));
        assert!(view.update_in(cx, |v, window, cx| v.escape_typing(window, cx)));
        cx.read(|cx| assert!(view.read(cx).file_menu.is_none()));
    }

    #[gpui::test]
    fn a_line_that_is_no_row_of_the_diff_is_refused(cx: &mut TestAppContext) {
        let (view, cx, _) = open_reviewed(cx, false);
        let err = view.update_in(cx, |v, window, cx| v.act("diff.comment", &json!({ "path": "src/f0000.rs", "line": 99 }), window, cx)).unwrap_err();
        assert!(err.contains("no row"), "{err}");
        let err = view.update_in(cx, |v, window, cx| v.act("diff.comment", &json!({ "path": "src/f0000.rs" }), window, cx)).unwrap_err();
        assert!(err.contains("together"), "{err}");
        cx.read(|cx| assert!(view.read(cx).composer.is_none()));
    }

    #[gpui::test]
    fn the_overview_row_opens_a_page_of_every_comment_and_a_comment_opens_in_the_diff(cx: &mut TestAppContext) {
        let (view, cx, _spare) = open_reviewed(cx, false);
        assert!(cx.debug_bounds("diff-overview").is_none(), "the person left the Overview for the diff");
        let row = cx.debug_bounds("diff-overview-row").expect("the Overview row sits above the files");
        let first_file = cx.debug_bounds("diff-rail-0").expect("the files are listed");
        assert!(row.origin.y < first_file.origin.y);
        cx.simulate_click(row.center(), Modifiers::none());
        cx.run_until_parked();
        cx.read(|cx| assert!(view.read(cx).overview));
        assert!(cx.debug_bounds("diff-overview").is_some(), "the page takes the diff's place");
        let y = |cx: &mut VisualTestContext, selector: &'static str| cx.debug_bounds(selector).unwrap_or_else(|| panic!("{selector} is listed")).origin.y;
        let (file, five, nine) = (y(cx, "diff-overview-rc-f"), y(cx, "diff-overview-rc-5"), y(cx, "diff-overview-rc-9"));
        assert!(file < five && five < nine, "in walk order: the file comment, then by line");

        let nine = cx.debug_bounds("diff-overview-rc-9").unwrap();
        cx.simulate_click(nine.origin + gpui::point(gpui::px(24.0), gpui::px(12.0)), Modifiers::none());
        cx.run_until_parked();
        cx.read(|cx| {
            let v = view.read(cx);
            assert!(!v.overview, "the comment opens in the diff");
            assert_eq!(v.walk.and_then(|at| v.cards.get(at)).map(|c| c.comment.id.as_str()), Some("rc-9"), "the walk starts on it");
        });
        assert!(cx.debug_bounds("diff-overview").is_none());

        assert_eq!(act(&view, cx, "diff.stop_walk", json!({}))["walk"], serde_json::Value::Null);
        assert_eq!(act(&view, cx, "diff.overview", json!({}))["overview"], true);
        assert_eq!(act(&view, cx, "diff.stop_walk", json!({}))["overview"], false, "Escape closes the Overview");
        act(&view, cx, "diff.overview", json!({}));
        let second = cx.debug_bounds("diff-rail-1").unwrap();
        cx.simulate_click(second.center(), Modifiers::none());
        cx.run_until_parked();
        cx.read(|cx| assert!(!view.read(cx).overview, "a file row opens that file"));
    }

    #[gpui::test]
    fn earlier_rounds_fold_under_the_overview_and_stay_out_of_the_send(cx: &mut TestAppContext) {
        let mut state = reviewed(false);
        state.earlier = serde_json::from_value(json!([{ "id": "rv-0", "author": "claude", "agent": "claude", "head": "0ld0000", "summary": "First look.", "created_at": "2026-12-05T01:00:00.000000000Z", "comments": [
            { "id": "rc-old", "review": "rv-0", "kind": "lines", "path": "src/f0000.rs", "start_side": "additions", "start_line": 5, "end_side": "additions", "end_line": 5, "quote": "+fn old() {}", "text": "fixed since", "severity": "issue", "status": "superseded" },
        ] }]))
        .unwrap();
        let fake = Fake { changes: changed(2), reviews: Arc::new(Mutex::new(state)), ..Fake::default() };
        let (view, cx) = open(cx, fake);
        cx.read(|cx| assert_eq!(view.read(cx).send_count(), 3, "only the current round's comments go out"));
        if !cx.read(|cx| view.read(cx).overview) {
            act(&view, cx, "diff.overview", json!({}));
        }
        let header = cx.debug_bounds("diff-overview-earlier").expect("earlier rounds have a header");
        assert!(cx.debug_bounds("diff-earlier-rc-old").is_none(), "folded at first");
        assert!(cx.debug_bounds("diff-overview-rc-5").unwrap().origin.y < header.origin.y, "below the current round");
        cx.simulate_click(header.center(), Modifiers::none());
        cx.run_until_parked();
        assert!(cx.debug_bounds("diff-earlier-rc-old").is_some(), "a click opens it");
        assert!(cx.read(|cx| view.read(cx).cards.iter().all(|c| c.comment.id != "rc-old")), "an earlier comment draws no card in the diff");
    }

    #[gpui::test]
    fn the_overview_describes_the_commits_beside_a_facts_column_and_lists_no_files(cx: &mut TestAppContext) {
        let mut changes = changed(2);
        changes.branch = "feat/retry".into();
        changes.commits = vec![
            CommitInfo { id: "c2".into(), subject: "fix: keep the backoff short".into(), ..CommitInfo::default() },
            CommitInfo { id: "c1".into(), subject: "feat: retry once".into(), body: "The first request drops after a cold start.".into(), ..CommitInfo::default() },
        ];
        let (view, cx) = open(cx, Fake { changes, ..Fake::default() });
        act(&view, cx, "diff.overview", json!({}));
        cx.run_until_parked();
        let first = cx.debug_bounds("diff-overview-commit-0").expect("the first commit leads the description");
        let second = cx.debug_bounds("diff-overview-commit-1").expect("each commit is described");
        assert!(first.origin.y < second.origin.y);
        cx.read(|cx| assert_eq!(view.read(cx).described_commits().iter().map(|c| c.id.as_str()).collect::<Vec<_>>(), ["c1", "c2"], "oldest first, as the commit bar counts them"));
        cx.read(|cx| assert!(view.read(cx).markdown.contains_key("cm:c1"), "a commit's body reads as Markdown"));
        assert!(cx.debug_bounds("diff-overview-commit-2").is_none());
        let facts = cx.debug_bounds("diff-overview-facts").expect("the facts sit in their own column");
        assert!(facts.origin.x > first.origin.x + first.size.width, "the facts column is right of the description");
        assert!(cx.debug_bounds("diff-overview-facts-edge").is_some(), "the facts column resizes from its edge");
        let source = include_str!("mod.rs");
        assert!(!source.contains(&["diff-overview", "-file"].concat()), "the page lists no files: the rail does");
    }

    #[gpui::test]
    fn a_reviewed_diff_opens_on_its_overview_until_the_person_moves(cx: &mut TestAppContext) {
        let (view, cx) = open(cx, Fake { changes: changed(2), reviews: Arc::new(Mutex::new(reviewed(false))), ..Fake::default() });
        cx.read(|cx| assert!(view.read(cx).overview, "a review waits on the Overview, so the diff opens there"));
        assert!(cx.debug_bounds("diff-overview").is_some());
        act(&view, cx, "diff.overview", json!({}));
        view.update(cx, |v, cx| v.read_reviews(cx));
        cx.run_until_parked();
        cx.read(|cx| assert!(!view.read(cx).overview, "a later read keeps the person's choice"));
    }

    #[gpui::test]
    fn the_overview_shows_the_branch_description_above_commits_that_fold(cx: &mut TestAppContext) {
        let text = "Limits login tries.\n\n## Before and after\n\nFive tries a minute per address.";
        let mut state = reviewed(false);
        state.description = Some(super::data::Description { review: "rv-1".into(), author: "claude".into(), agent: "claude".into(), head: "abc1234".into(), text: text.into(), ..Default::default() });
        let mut changes = changed(2);
        changes.commits = vec![CommitInfo { id: "c1".into(), subject: "feat: retry once".into(), body: "The first request drops.".into(), ..CommitInfo::default() }];
        let (view, cx) = open(cx, Fake { changes, reviews: Arc::new(Mutex::new(state)), ..Fake::default() });
        let description = cx.debug_bounds("diff-overview-description").expect("the description has its own section");
        let commits = cx.debug_bounds("diff-overview-commits").expect("the commits have their own labeled section");
        assert!(description.origin.y < commits.origin.y, "the description leads, the commits follow");
        cx.read(|cx| assert_eq!(view.read(cx).markdown.get("desc:rv-1").map(String::as_str), Some(text), "the description reads as Markdown"));
        let row = cx.debug_bounds("diff-overview-commit-0").expect("a commit is one row");
        cx.simulate_click(row.origin + gpui::point(gpui::px(40.0), gpui::px(10.0)), Modifiers::none());
        cx.run_until_parked();
        cx.read(|cx| assert!(view.read(cx).open_commits.contains("c1"), "a click opens the commit's message"));
        cx.simulate_click(commits.center(), Modifiers::none());
        cx.run_until_parked();
        assert!(cx.debug_bounds("diff-overview-commit-0").is_none(), "the section folds");
    }

    #[gpui::test]
    fn a_description_behind_the_branch_says_so_and_clear_takes_it_away(cx: &mut TestAppContext) {
        let mut state = reviewed(false);
        let behind = super::data::Standing::Behind { commits: 3 };
        state.description = Some(super::data::Description { review: "rv-1".into(), agent: "claude".into(), head: "7a428924303".into(), text: "Old.".into(), standing: behind, ..Default::default() });
        let fake = Fake { changes: changed(2), reviews: Arc::new(Mutex::new(state)), ..Fake::default() };
        let spare = fake.spare();
        let (view, cx) = open(cx, fake);
        assert!(cx.debug_bounds("diff-overview-description-stale").is_some(), "a description behind the branch says so");
        let clear = cx.debug_bounds("diff-overview-description-clear").expect("the description has Clear");
        cx.simulate_click(clear.center(), Modifiers::none());
        cx.run_until_parked();
        assert_eq!(*spare.descriptions_cleared.lock().unwrap(), 1, "Clear asks the daemon, with no confirm, as Dismiss does");
        cx.read(|cx| assert!(view.read(cx).reviews.as_ref().unwrap().description.is_none()));
        assert!(cx.debug_bounds("diff-overview-description").is_none(), "the section goes");
    }

    #[gpui::test]
    fn a_description_for_the_branch_head_has_no_stale_line(cx: &mut TestAppContext) {
        let mut state = reviewed(false);
        state.description =
            Some(super::data::Description { review: "rv-1".into(), agent: "claude".into(), head: "abc1234".into(), text: "Now.".into(), standing: super::data::Standing::Head, ..Default::default() });
        let (_view, cx) = open(cx, Fake { changes: changed(2), reviews: Arc::new(Mutex::new(state)), ..Fake::default() });
        assert!(cx.debug_bounds("diff-overview-description").is_some());
        assert!(cx.debug_bounds("diff-overview-description-stale").is_none());
        assert!(cx.debug_bounds("diff-overview-description-clear").is_some(), "Clear is there whatever the standing");
    }

    #[gpui::test]
    fn a_thread_embeds_the_rows_it_is_about_and_resolve_folds_it(cx: &mut TestAppContext) {
        let (view, cx, spare) = open_reviewed(cx, false);
        act(&view, cx, "diff.overview", json!({}));
        cx.run_until_parked();
        cx.read(|cx| {
            let v = view.read(cx);
            let rows = |id: &str| v.thread_code[id].rows.iter().map(|r| (r.kind, r.old_line, r.new_line, r.text.clone())).collect::<Vec<_>>();
            assert_eq!(rows("rc-5"), [(RowKind::Addition, 0, 5, "fn a() {}".to_owned())], "the diff's own rows while they still read as quoted");
            assert_eq!(rows("rc-9"), [(RowKind::Addition, 0, 9, "something else".to_owned())], "else the rows the comment quoted");
            assert!(!v.thread_code.contains_key("rc-f"), "a file comment embeds no rows");
        });
        assert!(cx.debug_bounds("diff-overview-rc-5-lines").is_some(), "the range says which lines");
        let review = cx.debug_bounds("diff-overview-review-0").expect("the review's header");
        let rail = cx.debug_bounds("diff-overview-review-0-threads").expect("the review's rail");
        let thread = cx.debug_bounds("diff-overview-rc-5").unwrap();
        assert!(rail.origin.x > review.origin.x && thread.origin.x > rail.origin.x + gpui::px(8.0), "threads sit inset from their review, right of its rail");
        assert!(rail.origin.y >= review.origin.y + review.size.height && rail.contains(&thread.origin), "the rail runs from under the header along its threads");
        let reply = cx.debug_bounds("diff-overview-rc-5-reply").expect("each thread has a reply box");
        cx.simulate_click(reply.center(), Modifiers::none());
        cx.read(|cx| assert!(matches!(&view.read(cx).composer.as_ref().unwrap().purpose, super::Purpose::Reply { parent } if parent == "rc-5")));
        view.update_in(cx, |v, window, cx| v.close_composer(window, cx));
        let resolve = cx.debug_bounds("diff-overview-rc-5-resolve").expect("each thread has Resolve");
        cx.simulate_click(resolve.center(), Modifiers::none());
        cx.run_until_parked();
        assert_eq!(*spare.dismissed.lock().unwrap(), [Dismiss::Comment("rc-5".into())], "Resolve dismisses the comment, so it is not sent");
        assert!(cx.debug_bounds("diff-overview-rc-5").is_some(), "a resolved thread stays listed");
        assert!(cx.debug_bounds("diff-overview-rc-5-lines").is_none(), "folded");
        let head = cx.debug_bounds("diff-overview-rc-5").unwrap();
        cx.simulate_click(head.origin + gpui::point(gpui::px(24.0), gpui::px(12.0)), Modifiers::none());
        cx.run_until_parked();
        assert!(cx.debug_bounds("diff-overview-rc-5-lines").is_some(), "a click opens it again");
        assert!(cx.debug_bounds("diff-overview-rc-5-reply").is_none(), "with no reply box");
    }

    /// The Overview of a review with thirty threads, far more than fit on the page.
    fn open_long_overview(cx: &mut TestAppContext) -> (Entity<DiffView>, &mut VisualTestContext) {
        let mut state = reviewed(false);
        let one = state.open[0].comments.iter().find(|c| c.id == "rc-f").unwrap().clone();
        state.open[0].comments = (0..30).map(|n| super::data::Comment { id: format!("rc-{n}"), ..one.clone() }).collect();
        let (view, cx) = open(cx, Fake { changes: changed(2), reviews: Arc::new(Mutex::new(state)), ..Fake::default() });
        cx.read(|cx| assert!(view.read(cx).overview));
        (view, cx)
    }

    #[track_caller]
    fn assert_box_ready_on_the_overview(view: &Entity<DiffView>, cx: &mut VisualTestContext) {
        let page = cx.debug_bounds("diff-overview").expect("the Overview shows");
        let input = cx.debug_bounds("diff-composer-input").expect("the comment box is drawn");
        let save = cx.debug_bounds("diff-composer-actions").expect("its buttons are drawn");
        assert!(input.top() >= page.top() && save.bottom() <= page.bottom(), "the whole box shows: {input:?} to {save:?} in {page:?}");
        view.update_in(cx, |v, window, cx| assert!(v.typing(window, cx), "the box has the keyboard"));
    }

    #[gpui::test]
    fn a_reply_box_at_the_overviews_bottom_edge_comes_into_view_and_stays_there_as_it_grows(cx: &mut TestAppContext) {
        let (view, cx) = open_long_overview(cx);
        let page = cx.debug_bounds("diff-overview").unwrap();
        let reply = cx.debug_bounds("diff-overview-rc-20-reply").expect("each thread has a reply box");
        scroll_over(cx, "diff-overview", point(px(0.0), page.bottom() - px(4.0) - reply.bottom()));
        click(cx, "diff-overview-rc-20-reply");
        assert_box_ready_on_the_overview(&view, cx);
        let height = |cx: &mut VisualTestContext| cx.debug_bounds("diff-composer-input").unwrap().size.height;
        let empty = height(cx);
        cx.simulate_input(&"a reply of many words ".repeat(60));
        cx.run_until_parked();
        assert!(height(cx) > empty, "the box grew");
        assert_box_ready_on_the_overview(&view, cx);
    }

    #[gpui::test]
    fn a_scripted_reply_out_of_sight_on_the_overview_comes_into_view(cx: &mut TestAppContext) {
        let (view, cx) = open_long_overview(cx);
        for comment in ["rc-25", "rc-1"] {
            act(&view, cx, "diff.reply", json!({ "comment": comment }));
            assert_box_ready_on_the_overview(&view, cx);
        }
    }

    #[gpui::test]
    fn a_reply_saved_from_a_script_does_not_move_the_overview(cx: &mut TestAppContext) {
        let (view, cx) = open_long_overview(cx);
        act(&view, cx, "diff.reply", json!({ "comment": "rc-25", "text": "from a script" }));
        cx.read(|cx| {
            let v = view.read(cx);
            assert_eq!((v.drafts.len(), v.composer.is_none(), v.overview_scroll.offset().y), (1, true, px(0.0)));
        });
    }

    #[gpui::test]
    fn a_theme_switch_recolors_a_threads_code(cx: &mut TestAppContext) {
        let (view, cx, _spare) = open_reviewed(cx, false);
        act(&view, cx, "diff.overview", json!({}));
        cx.run_until_parked();
        let colors = |cx: &mut gpui::VisualTestContext| cx.read(|cx| view.read(cx).thread_code["rc-5"].spans.concat().into_iter().map(|(_, s)| s.color).collect::<Vec<_>>());
        let before = colors(cx);
        assert!(before.iter().any(Option::is_some), "the thread's code is colored");
        let original = crate::settings::get();
        let other = if original.theme == "hive-light" { "hive" } else { "hive-light" }.to_owned();
        let theirs = crate::markdown::highlight::syntax_colors();
        let changed = crate::settings::set(crate::settings::Settings { theme: other.clone(), ..(*original).clone() });
        assert!(changed, "set {other:?} over {:?}", original.theme);
        assert_ne!(crate::markdown::highlight::syntax_colors(), theirs, "the themes color code apart");
        view.update(cx, |v, cx| v.recolor_on_theme_change(cx));
        cx.run_until_parked();
        let after = colors(cx);
        crate::settings::set((*original).clone());
        assert_ne!(before, after, "the other theme's colors");
    }

    #[gpui::test]
    fn a_narrow_overview_stacks_its_facts_above_the_reviews(cx: &mut TestAppContext) {
        let (view, cx) = open(cx, Fake { changes: changed(2), reviews: Arc::new(Mutex::new(reviewed(false))), ..Fake::default() });
        assert!(cx.debug_bounds("diff-overview-facts-edge").is_some(), "wide, the facts are a column that resizes from its edge");
        cx.simulate_resize(gpui::size(gpui::px(700.0), gpui::px(900.0)));
        cx.run_until_parked();
        cx.update(|window, _| window.refresh());
        cx.run_until_parked();
        cx.read(|cx| assert!(view.read(cx).overview_width.get() < gpui::px(720.0)));
        assert!(cx.debug_bounds("diff-overview-facts-edge").is_none(), "narrow, no side column");
        let facts = cx.debug_bounds("diff-overview-facts").expect("the facts stay on the page");
        let thread = cx.debug_bounds("diff-overview-rc-5").unwrap();
        assert!(facts.origin.y < thread.origin.y && facts.origin.x <= thread.origin.x + gpui::px(1.0), "above the reviews, in the page's column");
    }

    #[gpui::test]
    fn a_comment_on_the_changes_as_a_whole_is_refused_send_s_note_says_it(cx: &mut TestAppContext) {
        let (view, cx) = open(cx, Fake { changes: changed(1), ..Fake::default() });
        let err = view.update_in(cx, |v, window, cx| v.act("diff.comment", &json!({ "kind": "review" }), window, cx)).unwrap_err();
        assert!(err.contains("note"), "{err}");
    }

    /// A click in any comment box focuses it, even when the diff had the keys: the diff body's own
    /// mouse-down must not take focus back from the box.
    #[gpui::test]
    fn a_click_in_a_comment_box_gives_it_the_keys(cx: &mut TestAppContext) {
        let (view, cx, _spare) = open_reviewed(cx, false);
        let click_into_box = |cx: &mut VisualTestContext| {
            view.update_in(cx, |v, window, cx| v.focus.focus(window, cx));
            cx.run_until_parked();
            let bounds = cx.debug_bounds("diff-composer-input").expect("the box is drawn");
            cx.simulate_click(bounds.center(), Modifiers::none());
            cx.update(|window, cx| assert!(view.read(cx).composer.as_ref().unwrap().input.read(cx).focus_handle(cx).is_focused(window), "the click focuses the box"));
        };
        act(&view, cx, "diff.comment", json!({}));
        click_into_box(cx);
        view.update_in(cx, |v, window, cx| v.reply_to("rc-5", window, cx)).unwrap();
        click_into_box(cx);
        type_into_composer(&view, cx, "a draft to edit");
        save_composer(&view, cx);
        let id = cx.read(|cx| view.read(cx).drafts[0].id.clone());
        view.update_in(cx, |v, window, cx| v.edit_draft(&id, window, cx)).unwrap();
        click_into_box(cx);
    }

    #[gpui::test]
    fn editing_a_draft_sends_its_id_and_deleting_it_sends_uncomment(cx: &mut TestAppContext) {
        let fake = Fake { changes: changed(2), reviews: Arc::new(Mutex::new(drafted(json!({ "base": "branch" })))), ..Fake::default() };
        let spare = fake.spare();
        let (view, cx) = open(cx, fake);
        assert!(items_under(&view, cx, Item::Row(0, 0, 0), 3).contains(&Item::Draft(0, 0)), "a draft of this comparison sits under its row");
        view.update_in(cx, |v, window, cx| v.edit_draft("rc-d1", window, cx)).unwrap();
        cx.read(|cx| assert_eq!(view.read(cx).composer.as_ref().unwrap().input.read(cx).value().to_string(), "mine", "the box starts with the text"));
        type_into_composer(&view, cx, "better");
        save_composer(&view, cx);
        assert_eq!(spare.comments.lock().unwrap().last().unwrap().1, CommentWrite::Edit { id: "rc-d1".into(), text: "better".into() });
        cx.read(|cx| assert_eq!(view.read(cx).drafts[0].text, "better"));
        view.update(cx, |v, cx| v.delete_draft("rc-d1".into(), cx));
        cx.run_until_parked();
        assert_eq!(*spare.uncommented.lock().unwrap(), ["rc-d1"]);
        cx.read(|cx| assert!(view.read(cx).drafts.is_empty() && !view.read(cx).items.iter().any(|i| matches!(i, Item::Draft(..)))));
    }

    #[gpui::test]
    fn a_reply_goes_out_under_its_agent_comment_and_r_replies_to_the_walk(cx: &mut TestAppContext) {
        let (view, cx, spare) = open_reviewed(cx, false);
        act(&view, cx, "diff.walk", json!({}));
        assert_eq!(act(&view, cx, "diff.next_comment", json!({}))["walk"], 2);
        assert_eq!(act(&view, cx, "diff.overview", json!({}))["composer"], "reply", "r replies while a walk is on");
        cx.read(|cx| assert!(matches!(&view.read(cx).composer.as_ref().unwrap().purpose, super::Purpose::Reply { parent } if parent == "rc-5")));
        type_into_composer(&view, cx, "the name is on purpose");
        save_composer(&view, cx);
        assert_eq!(spare.comments.lock().unwrap().last().unwrap().1, CommentWrite::Reply { parent: "rc-5".into(), text: "the name is on purpose".into() });
        cx.read(|cx| {
            let v = view.read(cx);
            assert_eq!(v.drafts[0].parent.as_deref(), Some("rc-5"));
            assert!(v.unplaced.is_empty() && !v.items.iter().any(|i| matches!(i, Item::Draft(..))), "a reply is drawn under its agent card, not as a card of its own");
        });
        let err = view.update_in(cx, |v, window, cx| v.act("diff.reply", &json!({ "comment": "rc-nope" }), window, cx)).unwrap_err();
        assert!(err.contains("rc-nope"), "{err}");
        act(&view, cx, "diff.stop_walk", json!({}));
        let err = view.update_in(cx, |v, window, cx| v.act("diff.reply", &json!({}), window, cx)).unwrap_err();
        assert!(err.contains("walk"), "{err}");
    }

    #[gpui::test]
    fn a_draft_of_another_comparison_is_listed_on_the_overview_not_under_the_rows(cx: &mut TestAppContext) {
        let fake = Fake { changes: changed(2), reviews: Arc::new(Mutex::new(drafted(json!({ "base": "staged" })))), ..Fake::default() };
        let (view, cx) = open(cx, fake);
        cx.read(|cx| {
            let v = view.read(cx);
            assert!(!v.items.iter().any(|i| matches!(i, Item::Draft(..))));
            assert_eq!(v.unplaced, [0]);
        });
    }

    #[gpui::test]
    fn send_with_nothing_to_send_is_refused_and_its_pill_stays_with_the_count_zero(cx: &mut TestAppContext) {
        let fake = Fake { changes: changed(1), ..Fake::default() };
        let spare = fake.spare();
        let (view, cx) = open(cx, fake);
        let err = view.update_in(cx, |v, window, cx| v.act("diff.send", &json!({}), window, cx)).unwrap_err();
        assert!(err.contains("nothing to send"), "{err}");
        assert!(spare.sends.lock().unwrap().is_empty());
        assert!(cx.debug_bounds("diff-send").is_some(), "the control fades, it is never hidden");
        cx.read(|cx| assert_eq!(view.read(cx).send_blocker(&SendTargets::default()), Some("Nothing to send: write a comment, or wait for an agent's review")));
    }

    #[gpui::test]
    fn send_types_the_review_into_the_agent_and_says_how_many_comments_went_where(cx: &mut TestAppContext) {
        let fake = Fake { changes: changed(2), reviews: Arc::new(Mutex::new(drafted(json!({ "base": "branch" })))), ..Fake::default() };
        let spare = fake.spare();
        let (view, cx) = open(cx, fake);
        let (seen, _keep) = toasts(&view, cx);
        let revealed = Arc::new(Mutex::new(Vec::<String>::new()));
        let _reveals = cx.update(|_, cx| {
            let revealed = revealed.clone();
            cx.subscribe(&view, move |_, event: &super::DiffEvent, _| {
                if let super::DiffEvent::Reveal(address) = event {
                    revealed.lock().unwrap().push(address.clone());
                }
            })
        });
        cx.read(|cx| assert_eq!(view.read(cx).send_count(), 4, "one draft comment and three agent comments"));
        let started = act(&view, cx, "diff.send", json!({ "note": "mind the tests" }));
        assert_eq!(started["sending"], true);
        cx.read(|cx| assert_eq!(view.read(cx).last_sent, Some(4)));
        assert_eq!(*spare.sends.lock().unwrap(), [SendRequest { note: Some("mind the tests".into()), to: None, agent: None }]);
        let toast = seen.lock().unwrap()[0].clone();
        assert_eq!((toast["title"].as_str(), toast["level"].as_str()), (Some("Sent 4 comments to the agent"), Some("info")));
        assert_eq!(*revealed.lock().unwrap(), ["t4"], "the send takes the person to the terminal it went to");
        cx.read(|cx| {
            let v = view.read(cx);
            assert!(!v.sending && v.drafts.is_empty() && v.cards.is_empty(), "the reviews are read again after the send");
        });
        let err = view.update_in(cx, |v, window, cx| v.act("diff.send", &json!({}), window, cx)).unwrap_err();
        assert!(err.contains("nothing to send"), "{err}");
    }

    #[gpui::test]
    fn a_thread_shows_the_sent_and_agent_answers_in_order_under_its_card(cx: &mut TestAppContext) {
        let mut state = reviewed(false);
        let answer = |id: &str, kind: &str, author: &str, status: &str, text: &str| json!({ "id": id, "review": "rv-x", "parent": "rc-5", "kind": "lines", "path": "src/f0000.rs", "start_side": "additions", "start_line": 5, "end_side": "additions", "end_line": 5, "quote": "+fn a() {}", "text": text, "status": status, "author_kind": kind, "author": author, "agent": if kind == "agent" { "claude" } else { "" } });
        state.replies = serde_json::from_value(json!([answer("rc-r1", "human", "me", "sent", "it is the retry count"), answer("rc-r2", "agent", "claude", "open", "made it a `const`")])).unwrap();
        state.open[0].comments.push(
            serde_json::from_value(
                json!({ "id": "rc-r2", "review": "rv-1", "parent": "rc-5", "kind": "lines", "path": "src/f0000.rs", "start_line": 5, "text": "made it a `const`", "status": "open" }),
            )
            .unwrap(),
        );
        let (view, cx) = open(cx, Fake { changes: changed(1), reviews: Arc::new(Mutex::new(state)), ..Fake::default() });
        cx.read(|cx| {
            let v = view.read(cx);
            assert!(v.cards.iter().all(|c| c.comment.parent.is_none()), "an answer is never a card of its own");
            assert!(v.markdown.contains_key("rp:rc-r1") && v.markdown.contains_key("rp:rc-r2"), "answers read as Markdown");
        });
        view.update(cx, |v, cx| {
            let at = v.cards.iter().position(|c| c.comment.id == "rc-5").unwrap();
            v.walk = Some(at);
            v.focus_walk(cx);
        });
        cx.run_until_parked();
        let (mine, agent) = (cx.debug_bounds("diff-thread-rc-r1").expect("the sent answer is drawn"), cx.debug_bounds("diff-thread-rc-r2").expect("the agent's answer is drawn"));
        assert!(mine.origin.y < agent.origin.y, "oldest first");
    }

    #[gpui::test]
    fn a_persons_comment_reads_as_markdown_and_an_edit_draws_it_again(cx: &mut TestAppContext) {
        let fake = Fake { changes: changed(1), reviews: Arc::new(Mutex::new(drafted(json!({ "base": "branch" })))), ..Fake::default() };
        let spare = fake.spare();
        let (view, cx) = open(cx, fake);
        let key = cx.read(|cx| super::draft_key(&view.read(cx).drafts[0]));
        cx.read(|cx| assert!(view.read(cx).markdown.contains_key(&key), "the draft has a Markdown view"));
        spare.reviews.lock().unwrap().draft.as_mut().unwrap().comments[0].text = "use `allows` here".into();
        view.update(cx, |v, cx| v.read_reviews(cx));
        cx.run_until_parked();
        cx.read(|cx| {
            let v = view.read(cx);
            let edited = super::draft_key(&v.drafts[0]);
            assert!(edited != key && v.markdown.contains_key(&edited) && !v.markdown.contains_key(&key), "the edited text gets a new view and the old one goes");
        });
    }

    #[gpui::test]
    fn a_failed_send_raises_an_error_toast_that_can_copy_the_text(cx: &mut TestAppContext) {
        let mut fake = Fake { changes: changed(1), reviews: Arc::new(Mutex::new(reviewed(false))), ..Fake::default() };
        fake.send_error = Some(SendError { message: "the terminal went away".into(), text: Some("# Code Review Feedback\n\n1. fix it".into()) });
        let (view, cx) = open(cx, fake);
        let (seen, _keep) = toasts(&view, cx);
        act(&view, cx, "diff.send", json!({}));
        let toast = seen.lock().unwrap()[0].clone();
        assert_eq!((toast["level"].as_str(), toast["body"].as_str()), (Some("error"), Some("the terminal went away")));
        assert_eq!(toast["actions"][0], json!({ "label": "Copy comments", "name": "app.copy", "args": { "text": "# Code Review Feedback\n\n1. fix it" } }));
        assert_eq!(toast["sticky"], true, "it stays until the person has copied the text");
        cx.read(|cx| assert!(!view.read(cx).sending, "a failure allows another try"));
        let plain = super::send_failed_toast(&SendError { message: "no".into(), text: None });
        assert_eq!(plain["actions"], json!([{ "label": "Dismiss" }]));
    }

    #[gpui::test]
    fn send_waits_when_the_agent_is_blocked_on_a_prompt_but_other_places_still_work(cx: &mut TestAppContext) {
        let fake = Fake {
            changes: changed(1),
            reviews: Arc::new(Mutex::new(reviewed(false))),
            blocked: true,
            others: vec![SendTarget { label: "notes".into(), to: Some("s-chat".into()), agent: None }],
            ..Fake::default()
        };
        let spare = fake.spare();
        let (view, cx) = open(cx, fake);
        assert!(cx.debug_bounds("diff-send").is_some() && cx.debug_bounds("diff-send-more").is_some(), "the control fades, it is never hidden");
        let targets = SendTargets { blocked: true, ..SendTargets::default() };
        cx.read(|cx| assert!(view.read(cx).send_blocker(&targets).is_some_and(|why| why.contains("prompt"))));
        let err = view.update_in(cx, |v, window, cx| v.act("diff.send", &json!({}), window, cx)).unwrap_err();
        assert!(err.contains("prompt"), "{err}");
        assert!(spare.sends.lock().unwrap().is_empty());
        act(&view, cx, "diff.send", json!({ "to": "s-chat" }));
        assert_eq!(*spare.sends.lock().unwrap(), [SendRequest { note: None, to: Some("s-chat".into()), agent: None }]);
    }

    #[gpui::test]
    fn the_send_menu_lists_the_note_and_the_other_places(cx: &mut TestAppContext) {
        let others = vec![SendTarget { label: "codex".into(), to: None, agent: Some("codex".into()) }, SendTarget { label: "notes".into(), to: Some("s-chat".into()), agent: None }];
        let fake = Fake { changes: changed(1), reviews: Arc::new(Mutex::new(reviewed(false))), others: others.clone(), ..Fake::default() };
        let spare = fake.spare();
        let (view, cx) = open(cx, fake);
        let entries = cx.read(|cx| view.read(cx).send_menu_entries(&SendTargets { others, ..SendTargets::default() }));
        let ids: Vec<String> = entries.iter().filter_map(|e| if let crate::ui::MenuEntry::Item { id, .. } = e { Some(id.to_string()) } else { None }).collect();
        assert_eq!(ids, ["note", "agent:codex", "to:s-chat"]);
        view.update_in(cx, |v, window, cx| v.pick_send("agent:codex", window, cx));
        cx.run_until_parked();
        assert_eq!(spare.sends.lock().unwrap()[0].agent.as_deref(), Some("codex"));
    }

    #[gpui::test]
    fn send_opens_the_menu_or_the_note_box_without_sending(cx: &mut TestAppContext) {
        let (view, cx, spare) = open_reviewed(cx, false);
        assert_eq!(act(&view, cx, "diff.send", json!({ "open": "menu" }))["send_menu"], true);
        let answer = act(&view, cx, "diff.send", json!({ "open": "note" }));
        assert_eq!((answer["note_box"].as_bool(), answer["send_menu"].as_bool()), (Some(true), Some(false)), "the note box closes the menu");
        cx.run_until_parked();
        assert!(spare.sends.lock().unwrap().is_empty());
        assert!(view.update_in(cx, |v, window, cx| v.act("diff.send", &json!({ "open": "list" }), window, cx)).is_err());
        let (empty, cx) = open(cx, Fake { changes: changed(1), ..Fake::default() });
        assert!(empty.update_in(cx, |v, window, cx| v.act("diff.send", &json!({ "open": "menu" }), window, cx)).is_err(), "nothing to send has no menu");
    }

    #[gpui::test]
    fn send_with_a_note_sends_the_typed_note(cx: &mut TestAppContext) {
        let (view, cx, spare) = open_reviewed(cx, false);
        view.update_in(cx, |v, window, cx| v.pick_send("note", window, cx));
        cx.read(|cx| assert!(view.read(cx).note.is_some()));
        view.update_in(cx, |v, window, cx| v.note.as_ref().unwrap().input.update(cx, |s, cx| s.set_value("focus on the tests".to_owned(), window, cx)));
        view.update_in(cx, |v, window, cx| v.send_note(window, cx));
        cx.run_until_parked();
        assert_eq!(spare.sends.lock().unwrap()[0].note.as_deref(), Some("focus on the tests"));
        cx.read(|cx| assert!(view.read(cx).note.is_none()));
    }

    #[gpui::test]
    fn a_review_event_reads_the_reviews_and_the_viewed_marks_again(cx: &mut TestAppContext) {
        let fake = Fake { changes: changed(1), ..Fake::default() };
        let (marks, reviews) = (fake.marks.clone(), fake.reviews.clone());
        let (view, cx) = open(cx, fake);
        cx.read(|cx| assert!(view.read(cx).viewed.is_empty() && view.read(cx).reviews.as_ref().is_some_and(|r| r.open.is_empty())));
        marks.lock().unwrap().insert("src/f0000.rs".into(), "v1".into());
        *reviews.lock().unwrap() = reviewed(false);
        view.update(cx, |v, cx| v.on_review_changed(cx));
        cx.run_until_parked();
        cx.read(|cx| {
            let v = view.read(cx);
            assert_eq!(v.viewed.get("src/f0000.rs").map(String::as_str), Some("v1"), "another pane's viewed mark shows here");
            assert_eq!(v.cards.len(), 3);
        });
    }

    /// Two drafts (a line and a file comment) and a reply, with the agent's three open comments of `reviewed`.
    fn postable() -> ReviewState {
        let mut state = drafted(json!({ "base": "branch" }));
        let draft = state.draft.as_mut().unwrap();
        draft.comments.push(
            serde_json::from_value(json!({ "id": "rc-d2", "review": "rv-d", "kind": "file", "path": "src/f0001.rs", "text": "Split the retry policy out of this file.", "status": "open" })).unwrap(),
        );
        draft.comments.push(serde_json::from_value(json!({ "id": "rc-d3", "review": "rv-d", "kind": "lines", "parent": "rc-5", "text": "it is the retry count", "status": "open" })).unwrap());
        state
    }

    fn the_plan() -> Published {
        Published {
            pr: PublishedPull { number: 7, repo: "acme/web".into(), base_ref: "release/1.4".into() },
            unpushed: Some(3),
            head_differs: true,
            outside: vec![PublishedOutside { comment: "rc-d2".into() }],
            posted_before: vec!["rc-9".into()],
            review_url: None,
        }
    }

    fn open_postable(cx: &mut TestAppContext, tweak: impl FnOnce(&mut Fake)) -> (Entity<DiffView>, &mut VisualTestContext, Fake) {
        let mut fake = Fake { changes: changed(2), reviews: Arc::new(Mutex::new(postable())), pull: Some(7), plan: the_plan(), ..Fake::default() };
        tweak(&mut fake);
        let spare = fake.spare();
        let (view, cx) = open(cx, fake);
        view.update(cx, |v, cx| v.set_overview(false, cx));
        cx.run_until_parked();
        (view, cx, spare)
    }

    fn ids(rows: &[&super::publish::PublishRow]) -> Vec<String> {
        rows.iter().map(|r| r.id.clone()).collect()
    }

    #[gpui::test]
    fn the_send_menu_offers_a_post_to_the_pull_request_only_when_the_session_has_one(cx: &mut TestAppContext) {
        let entries_of = |view: &Entity<DiffView>, cx: &mut VisualTestContext| {
            cx.read(|cx| view.read(cx).send_menu_entries(&SendTargets::default()))
                .into_iter()
                .map(|e| match e {
                    crate::ui::MenuEntry::Item { id, label, .. } => format!("{id}={label}"),
                    crate::ui::MenuEntry::Separator => "-".to_owned(),
                    _ => "other".to_owned(),
                })
                .collect::<Vec<_>>()
        };
        let (without, cx, _) = open_postable(cx, |fake| fake.pull = None);
        assert_eq!(entries_of(&without, cx), ["note=Send with a note\u{2026}"], "no pull request, no entry");
        let err = without.update_in(cx, |v, window, cx| v.act("diff.send", &json!({ "open": "github" }), window, cx)).unwrap_err();
        assert!(err.contains("no open GitHub pull request"), "{err}");
        let (with, cx, _) = open_postable(cx, |_| {});
        assert_eq!(entries_of(&with, cx), ["note=Send with a note\u{2026}", "-", "github=Post to GitHub PR #7\u{2026}"]);
        with.update_in(cx, |v, window, cx| v.pick_send("github", window, cx));
        cx.read(|cx| assert!(with.read(cx).publish.is_some(), "the entry opens the dialog"));
    }

    #[gpui::test]
    fn opening_the_dialog_checks_every_comment_and_ticks_only_the_persons_own(cx: &mut TestAppContext) {
        let (view, cx, spare) = open_postable(cx, |_| {});
        assert_eq!(act(&view, cx, "diff.send", json!({ "open": "github" }))["publish_box"], true);
        let all = ["rc-d1", "rc-d2", "rc-9", "rc-5", "rc-f"].map(String::from).to_vec();
        assert_eq!(
            *spare.published.lock().unwrap(),
            [PublishRequest { comments: all, event: PublishEvent::Approve, body: None, dry_run: true }],
            "one dry run for every candidate; the reply is not one"
        );
        cx.read(|cx| {
            let dialog = view.read(cx).publish.as_ref().unwrap();
            assert_eq!(dialog.rows.iter().map(|r| (r.id.as_str(), r.agent)).collect::<Vec<_>>(), [("rc-d1", false), ("rc-d2", false), ("rc-9", true), ("rc-5", true), ("rc-f", true)]);
            assert_eq!(dialog.rows[0].place, "src/f0000.rs \u{b7} +5");
            assert_eq!(dialog.rows[1].place, "src/f0001.rs \u{b7} whole file");
            assert_eq!(dialog.rows[3].place, "src/f0000.rs \u{b7} +5 \u{b7} claude \u{b7} issue");
            assert_eq!(ids(&dialog.chosen()), ["rc-d1", "rc-d2"], "the person's comments are ticked, the agent's are not");
            assert!(dialog.posted("rc-9") && !dialog.posted("rc-5"), "a comment on the pull request already is marked");
            assert!(!dialog.planning && dialog.error.is_none());
        });
        let (dialog, post) = (cx.debug_bounds("diff-publish").expect("the dialog is drawn"), cx.debug_bounds("diff-publish-post").expect("Post is drawn"));
        assert!(post.left() > dialog.left(), "{post:?} {dialog:?}");
        assert!(cx.debug_bounds("diff-publish-row-4").is_some(), "every comment has a row");
        view.update(cx, |v, cx| {
            v.toggle_publish("rc-9", cx);
            v.toggle_publish("rc-5", cx);
        });
        cx.read(|cx| assert_eq!(ids(&view.read(cx).publish.as_ref().unwrap().chosen()), ["rc-d1", "rc-d2", "rc-5"], "a comment already posted has no box to tick"));
        assert!(view.update_in(cx, |v, window, cx| v.escape_typing(window, cx)));
        cx.read(|cx| assert!(view.read(cx).publish.is_none(), "Esc cancels"));
    }

    fn stop(view: &Entity<DiffView>, cx: &mut VisualTestContext) -> Option<super::publish::Stop> {
        view.update_in(cx, |v, window, cx| v.publish.as_ref().unwrap().focused_stop(window, cx))
    }

    fn ticked_ids(view: &Entity<DiffView>, cx: &mut VisualTestContext) -> Vec<String> {
        cx.read(|cx| ids(&view.read(cx).publish.as_ref().unwrap().chosen()))
    }

    #[gpui::test]
    fn tab_walks_the_rows_skipping_a_posted_one_and_space_ticks_the_focused_row(cx: &mut TestAppContext) {
        use super::publish::Stop;
        let (view, cx, _) = open_postable(cx, |_| {});
        act(&view, cx, "diff.send", json!({ "open": "github" }));
        assert_eq!(stop(&view, cx), Some(Stop::Summary), "the summary has the keyboard when the dialog opens");
        cx.simulate_keystrokes("tab");
        assert_eq!(stop(&view, cx), Some(Stop::Row(0)), "Tab reaches the first row");
        cx.read(|cx| assert!(view.read(cx).publish.as_ref().unwrap().by_keyboard.shows()));
        cx.simulate_keystrokes("space");
        assert_eq!(ticked_ids(&view, cx), ["rc-d2"], "Space unticks the focused row");
        cx.simulate_keystrokes("space");
        assert_eq!(ticked_ids(&view, cx), ["rc-d1", "rc-d2"], "and ticks it again");
        for expected in [Stop::Row(1), Stop::Row(3), Stop::Row(4), Stop::Event, Stop::Summary, Stop::Row(0)] {
            cx.simulate_keystrokes("tab");
            assert_eq!(stop(&view, cx), Some(expected), "row 2 is on the pull request already and is no stop");
        }
        for expected in [Stop::Summary, Stop::Event, Stop::Row(4), Stop::Row(3), Stop::Row(1), Stop::Row(0)] {
            cx.simulate_keystrokes("shift-tab");
            assert_eq!(stop(&view, cx), Some(expected));
        }
        cx.simulate_keystrokes("tab tab space");
        assert_eq!(ticked_ids(&view, cx), ["rc-d1", "rc-d2", "rc-5"], "Space on an agent's row ticks it");
        cx.simulate_keystrokes("tab tab");
        assert_eq!(stop(&view, cx), Some(super::publish::Stop::Event));
        cx.simulate_keystrokes("space");
        assert_eq!(stop(&view, cx), Some(super::publish::Stop::Event), "Space on the review control ticks nothing");
        assert_eq!(ticked_ids(&view, cx), ["rc-d1", "rc-d2", "rc-5"]);
    }

    #[gpui::test]
    fn arrows_pick_the_review_while_it_has_the_keyboard_and_a_click_drops_the_focus_mark(cx: &mut TestAppContext) {
        use super::publish::Stop;
        let (view, cx, _) = open_postable(cx, |_| {});
        act(&view, cx, "diff.send", json!({ "open": "github" }));
        cx.simulate_keystrokes("shift-tab");
        assert_eq!(stop(&view, cx), Some(Stop::Event));
        let event = |view: &Entity<DiffView>, cx: &mut VisualTestContext| cx.read(|cx| view.read(cx).publish.as_ref().unwrap().event);
        cx.simulate_keystrokes("right");
        assert_eq!(event(&view, cx), PublishEvent::Approve);
        cx.simulate_keystrokes("left left");
        assert_eq!(event(&view, cx), PublishEvent::Pending, "the choice wraps");
        let row = cx.debug_bounds("diff-publish-row-1").expect("row drawn");
        cx.simulate_click(row.center(), Modifiers::default());
        assert_eq!(stop(&view, cx), Some(Stop::Row(1)), "a click puts the keyboard on the row");
        cx.read(|cx| assert!(!view.read(cx).publish.as_ref().unwrap().by_keyboard.shows(), "and shows no keyboard mark"));
        assert_eq!(ticked_ids(&view, cx), ["rc-d1"], "the click ticked the row");
    }

    #[gpui::test]
    fn esc_cancels_and_the_secondary_enter_posts_from_a_focused_row(cx: &mut TestAppContext) {
        let secondary = if cfg!(target_os = "macos") { "cmd-enter" } else { "ctrl-enter" };
        let (view, cx, spare) = open_postable(cx, |_| {});
        act(&view, cx, "diff.send", json!({ "open": "github" }));
        cx.simulate_keystrokes("tab");
        cx.simulate_keystrokes("escape");
        cx.read(|cx| assert!(view.read(cx).publish.is_none(), "Esc cancels with a row focused"));
        act(&view, cx, "diff.send", json!({ "open": "github" }));
        cx.simulate_keystrokes("tab");
        cx.simulate_keystrokes(secondary);
        cx.run_until_parked();
        let posts: Vec<_> = spare.published.lock().unwrap().iter().filter(|r| !r.dry_run).cloned().collect();
        assert_eq!(posts.len(), 1, "{posts:?}");
        assert_eq!(posts[0].comments, ["rc-d1", "rc-d2"]);
        cx.read(|cx| assert!(view.read(cx).publish.is_none(), "the post closes the dialog"));
    }

    #[gpui::test]
    fn the_dialog_names_the_repository_after_its_title(cx: &mut TestAppContext) {
        let (view, cx, _) = open_postable(cx, |_| {});
        act(&view, cx, "diff.send", json!({ "open": "github" }));
        let title = cx.debug_bounds("diff-publish-title").expect("title drawn");
        let repo = cx.debug_bounds("diff-publish-subtitle").expect("the repository is drawn");
        assert!(repo.left() > title.right() && repo.left() - title.right() < px(16.0), "{title:?} {repo:?}");
    }

    #[test]
    fn the_notes_name_what_the_pull_request_will_not_take_as_it_is() {
        let plan = the_plan();
        assert_eq!(
            super::publish::notes(&plan, 1),
            [
                "1 comment is on lines the PR's diff does not have (the PR compares against release/1.4). It goes into the review summary with its file and lines.",
                "3 commits are not pushed: comments are checked against the pushed head."
            ]
        );
        assert!(super::publish::notes(&plan, 2)[0].starts_with("2 comments are on lines") && super::publish::notes(&plan, 2)[0].contains("They go into the review summary with their file and lines."));
        assert_eq!(super::publish::notes(&Published { unpushed: Some(1), ..the_plan() }, 0), ["1 commit is not pushed: comments are checked against the pushed head."]);
        assert_eq!(super::publish::notes(&Published { unpushed: None, ..the_plan() }, 0), ["This checkout is not at the PR's head: comments are checked against the pushed head."]);
        assert!(super::publish::notes(&Published { unpushed: Some(0), head_differs: false, ..the_plan() }, 0).is_empty());
    }

    #[gpui::test]
    fn the_outside_note_counts_only_the_ticked_comments(cx: &mut TestAppContext) {
        let (view, cx, spare) = open_postable(cx, |_| {});
        act(&view, cx, "diff.send", json!({ "open": "github" }));
        cx.read(|cx| assert_eq!(view.read(cx).publish.as_ref().unwrap().chosen_outside(), 1, "the file comment is outside the pull request's diff"));
        view.update(cx, |v, cx| v.toggle_publish("rc-d2", cx));
        cx.read(|cx| assert_eq!(view.read(cx).publish.as_ref().unwrap().chosen_outside(), 0, "unticked, it no longer counts"));
        assert_eq!(spare.published.lock().unwrap().len(), 1, "ticking does not ask the daemon again");
    }

    #[gpui::test]
    fn posting_sends_the_ticked_comments_with_the_verdict_and_summary_then_closes_and_toasts(cx: &mut TestAppContext) {
        let (view, cx, spare) = open_postable(cx, |_| {});
        let (seen, _keep) = toasts(&view, cx);
        act(&view, cx, "diff.send", json!({ "open": "github" }));
        view.update(cx, |v, cx| {
            v.toggle_publish("rc-5", cx);
            v.set_publish_event(PublishEvent::RequestChanges, cx);
        });
        view.update_in(cx, |v, window, cx| v.publish.as_ref().unwrap().summary.update(cx, |s, cx| s.set_value("Please fix the retry.".to_owned(), window, cx)));
        let reads = *spare.state_reads.lock().unwrap();
        view.update_in(cx, |v, window, cx| v.post_review(window, cx));
        cx.run_until_parked();
        assert_eq!(
            spare.published.lock().unwrap()[1],
            PublishRequest { comments: ["rc-d1", "rc-d2", "rc-5"].map(String::from).to_vec(), event: PublishEvent::RequestChanges, body: Some("Please fix the retry.".into()), dry_run: false }
        );
        cx.read(|cx| assert!(view.read(cx).publish.is_none(), "a post that worked closes the dialog"));
        assert!(*spare.state_reads.lock().unwrap() > reads, "the reviews are read again");
        let toast = seen.lock().unwrap()[0].clone();
        assert_eq!((toast["title"].as_str(), toast["level"].as_str()), (Some("Posted 3 comments to PR #7"), Some("info")));
        assert_eq!(toast["actions"][0], json!({ "label": "Open on GitHub", "name": "url.open", "args": { "url": "https://github.com/acme/web/pull/7#pullrequestreview-1" } }));
    }

    #[gpui::test]
    fn a_failed_post_keeps_the_dialog_open_with_the_daemons_words(cx: &mut TestAppContext) {
        let error = PublishError { message: "GitHub: Unprocessable Entity".into(), hint: "the pending review was deleted: post again".into() };
        let (view, cx, spare) = open_postable(cx, |fake| fake.post_error = Some(error.clone()));
        let (seen, _keep) = toasts(&view, cx);
        act(&view, cx, "diff.send", json!({ "open": "github" }));
        view.update_in(cx, |v, window, cx| v.post_review(window, cx));
        cx.run_until_parked();
        cx.read(|cx| {
            let dialog = view.read(cx).publish.as_ref().expect("the dialog stays");
            assert_eq!((dialog.error.as_ref(), dialog.posting), (Some(&error), false));
            assert_eq!(ids(&dialog.chosen()), ["rc-d1", "rc-d2"], "what was ticked stays ticked");
        });
        assert!(seen.lock().unwrap().is_empty(), "the error is in the dialog, not a toast");
        view.update_in(cx, |v, window, cx| v.post_review(window, cx));
        cx.run_until_parked();
        assert_eq!(spare.published.lock().unwrap().iter().filter(|r| !r.dry_run).count(), 2, "the person can try again");
    }

    #[gpui::test]
    fn a_check_that_fails_says_why_and_post_waits(cx: &mut TestAppContext) {
        let error = PublishError { message: "branch fix has no open pull request on acme/web".into(), hint: "push the branch and open a pull request first".into() };
        let (view, cx, spare) = open_postable(cx, |fake| fake.dry_error = Some(error.clone()));
        act(&view, cx, "diff.send", json!({ "open": "github" }));
        cx.read(|cx| {
            let dialog = view.read(cx).publish.as_ref().unwrap();
            assert_eq!((dialog.error.as_ref(), dialog.blocker()), (Some(&error), Some("The pull request could not be read")));
        });
        view.update_in(cx, |v, window, cx| v.post_review(window, cx));
        cx.run_until_parked();
        assert_eq!(spare.published.lock().unwrap().len(), 1, "only the check ran");
    }

    #[gpui::test]
    fn post_is_disabled_with_nothing_ticked_unless_it_approves(cx: &mut TestAppContext) {
        let (view, cx, spare) = open_postable(cx, |_| {});
        act(&view, cx, "diff.send", json!({ "open": "github" }));
        cx.read(|cx| assert_eq!(view.read(cx).publish.as_ref().unwrap().blocker(), None));
        view.update(cx, |v, cx| {
            v.toggle_publish("rc-d1", cx);
            v.toggle_publish("rc-d2", cx);
        });
        cx.read(|cx| assert_eq!(view.read(cx).publish.as_ref().unwrap().blocker(), Some("Tick a comment to post")));
        view.update_in(cx, |v, window, cx| v.post_review(window, cx));
        cx.run_until_parked();
        assert_eq!(spare.published.lock().unwrap().len(), 1, "no post went out");
        view.update(cx, |v, cx| v.toggle_publish("rc-5", cx));
        cx.read(|cx| assert_eq!(view.read(cx).publish.as_ref().unwrap().blocker(), None));

        view.update(cx, |v, cx| {
            v.toggle_publish("rc-5", cx);
            v.set_publish_event(PublishEvent::Approve, cx);
        });
        cx.read(|cx| assert_eq!(view.read(cx).publish.as_ref().unwrap().blocker(), None, "an approval needs no comment"));
        view.update_in(cx, |v, window, cx| v.post_review(window, cx));
        cx.run_until_parked();
        let posts = spare.published.lock().unwrap().clone();
        assert_eq!(posts.len(), 2, "{posts:?}");
        let approval = &posts[1];
        assert!(approval.comments.is_empty() && approval.event == PublishEvent::Approve && !approval.dry_run, "{approval:?}");
    }

    /// Reads the pane again as after a gap, with `fake` as what the daemon answers now.
    fn read_after_a_gap(view: &Entity<DiffView>, cx: &mut VisualTestContext, fake: Fake) {
        view.update(cx, |v, cx| {
            v.source = Arc::new(fake);
            crate::daemon::count_gap_for_test("gap-diff");
            v.on_daemon_news(cx);
        });
        cx.run_until_parked();
        cx.update(|window, cx| window.draw(cx).clear(cx));
    }

    #[track_caller]
    fn still_typing(view: &Entity<DiffView>, cx: &mut VisualTestContext, when: &str) {
        cx.read(|cx| assert_eq!(view.read(cx).composer.as_ref().map(|c| c.input.read(cx).value().to_string()).as_deref(), Some("half a thought"), "{when}"));
        assert!(cx.debug_bounds("diff-composer-input").is_some(), "the comment box is drawn {when}");
    }

    fn of_gap_machine(view: &Entity<DiffView>, cx: &mut VisualTestContext) {
        view.update(cx, |v, cx| {
            v.session = "gap-diff/session/s-1".into();
            v.refresh(cx);
        });
        cx.run_until_parked();
    }

    #[gpui::test]
    fn a_comment_being_typed_stays_and_shows_when_the_diff_reads_again_after_a_gap(cx: &mut TestAppContext) {
        for args in [json!({ "path": "src/f0000.rs", "line": 5 }), json!({ "path": "src/f0000.rs", "file": true })] {
            let (view, cx, _) = open_reviewed(cx, false);
            of_gap_machine(&view, cx);
            if args["file"] == true {
                act(&view, cx, "diff.note", json!({ "path": "src/f0000.rs" }))
            } else {
                act(&view, cx, "diff.comment", args)
            };
            type_into_composer(&view, cx, "half a thought");
            let reviews = || Arc::new(Mutex::new(reviewed(false)));
            read_after_a_gap(&view, cx, Fake { changes: changed(2), reviews: reviews(), ..Fake::default() });
            still_typing(&view, cx, "with the same rows");
            read_after_a_gap(&view, cx, Fake { changes: changed(2), reviews: reviews(), hunks: vec![("@@ -40 +40 @@", 40)], ..Fake::default() });
            still_typing(&view, cx, "with its rows gone");
            cx.read(|cx| {
                let v = view.read(cx);
                let on_lines = matches!(v.composer.as_ref().unwrap().purpose, super::Purpose::Lines { .. });
                assert_eq!(v.composer_outdated(), on_lines, "a box on lines that left says so");
            });
            let mut without = changed(2);
            without.files.retain(|f| f.path != "src/f0000.rs");
            read_after_a_gap(&view, cx, Fake { changes: without, reviews: reviews(), ..Fake::default() });
            still_typing(&view, cx, "with its file gone");
            read_after_a_gap(&view, cx, Fake { changes: changed(0), reviews: reviews(), ..Fake::default() });
            still_typing(&view, cx, "with no changes left");
            let unavailable = Changes { unavailable: Some("The checkout is gone".into()), ..changed(0) };
            read_after_a_gap(&view, cx, Fake { changes: unavailable, reviews: reviews(), ..Fake::default() });
            still_typing(&view, cx, "with no checkout to compare");
            read_after_a_gap(&view, cx, Fake { changes: changed(2), reviews: reviews(), ..Fake::default() });
            still_typing(&view, cx, "with the file back");
        }
    }

    #[gpui::test]
    fn a_reply_and_a_note_being_typed_stay_when_the_reviews_read_again_after_a_gap(cx: &mut TestAppContext) {
        let (view, cx, _) = open_reviewed(cx, false);
        of_gap_machine(&view, cx);
        view.update_in(cx, |v, window, cx| v.reply_to("rc-5", window, cx)).unwrap();
        type_into_composer(&view, cx, "half a thought");
        read_after_a_gap(&view, cx, Fake { changes: changed(2), reviews: Arc::new(Mutex::new(reviewed(false))), ..Fake::default() });
        still_typing(&view, cx, "with its comment still there");
        read_after_a_gap(&view, cx, Fake { changes: changed(2), ..Fake::default() });
        still_typing(&view, cx, "with the comment it answers gone");

        view.update_in(cx, |v, window, cx| {
            v.close_composer(window, cx);
            v.open_note(window, cx);
            v.note.as_ref().unwrap().input.update(cx, |s, cx| s.set_value("half a note", window, cx));
        });
        read_after_a_gap(&view, cx, Fake { changes: changed(0), ..Fake::default() });
        cx.read(|cx| assert_eq!(view.read(cx).note.as_ref().map(|n| n.input.read(cx).value().to_string()).as_deref(), Some("half a note")));
    }

    #[gpui::test]
    fn a_comment_being_typed_shows_when_its_file_was_marked_viewed_elsewhere_in_a_gap(cx: &mut TestAppContext) {
        for hide in [false, true] {
            let (view, cx, _) = open_reviewed(cx, false);
            of_gap_machine(&view, cx);
            act(&view, cx, "diff.comment", json!({ "path": "src/f0000.rs", "line": 5 }));
            type_into_composer(&view, cx, "half a thought");
            cx.update(|window, cx| window.draw(cx).clear(cx));
            let sides = |cx: &mut VisualTestContext| cx.debug_bounds("diff-card-diff-composer").map(|b| (b.left(), b.right())).expect("the box is drawn");
            let in_stream = sides(cx);
            view.update(cx, |v, _| v.hide_viewed = hide);
            let marks: super::data::ViewedMarks = [("src/f0000.rs".to_owned(), "v1".to_owned())].into_iter().collect();
            read_after_a_gap(&view, cx, Fake { changes: changed(2), reviews: Arc::new(Mutex::new(reviewed(false))), marks: Arc::new(Mutex::new(marks)), ..Fake::default() });
            still_typing(&view, cx, "with its file folded or hidden");
            assert_eq!(sides(cx), in_stream, "the box keeps its sides when it moves above the body");
            cx.read(|cx| assert!(!view.read(cx).composer_outdated(), "its lines are still in the diff"));
        }
        let (view, cx, _) = open_reviewed(cx, false);
        of_gap_machine(&view, cx);
        view.update_in(cx, |v, window, cx| v.reply_to("rc-5", window, cx)).unwrap();
        type_into_composer(&view, cx, "half a thought");
        let marks: super::data::ViewedMarks = [("src/f0000.rs".to_owned(), "v1".to_owned())].into_iter().collect();
        read_after_a_gap(&view, cx, Fake { changes: changed(2), reviews: Arc::new(Mutex::new(reviewed(false))), marks: Arc::new(Mutex::new(marks)), ..Fake::default() });
        still_typing(&view, cx, "with the card it answers folded");
        cx.read(|cx| assert!(!view.read(cx).composer_outdated(), "the comment it answers is still there"));
        view.update(cx, |v, cx| v.set_overview(true, cx));
        cx.run_until_parked();
        cx.update(|window, cx| window.draw(cx).clear(cx));
        still_typing(&view, cx, "in the overview, which draws the thread");

        let draft = drafted(json!({ "base": "branch" }));
        let (view, cx) = open(cx, Fake { changes: changed(2), reviews: Arc::new(Mutex::new(draft.clone())), ..Fake::default() });
        view.update(cx, |v, cx| v.set_overview(false, cx));
        of_gap_machine(&view, cx);
        view.update_in(cx, |v, window, cx| v.edit_draft("rc-d1", window, cx)).unwrap();
        type_into_composer(&view, cx, "half a thought");
        read_after_a_gap(&view, cx, Fake { changes: changed(2), reviews: Arc::new(Mutex::new(draft)), ..Fake::default() });
        cx.read(|cx| assert!(!view.read(cx).composer_adrift(), "the draft's own card has the box"));
        still_typing(&view, cx, "on its card");
        let marks: super::data::ViewedMarks = [("src/f0000.rs".to_owned(), "v1".to_owned())].into_iter().collect();
        read_after_a_gap(&view, cx, Fake { changes: changed(2), reviews: Arc::new(Mutex::new(drafted(json!({ "base": "branch" })))), marks: Arc::new(Mutex::new(marks)), ..Fake::default() });
        still_typing(&view, cx, "with the edited draft folded");
    }

    #[gpui::test]
    fn an_edit_being_typed_shows_in_the_overview_also_when_its_thread_was_resolved_in_a_gap(cx: &mut TestAppContext) {
        use super::data::CommentStatus::{Dismissed, Open, Sent};
        let state = |parent: Option<&str>, status| {
            let mut state = reviewed(false);
            state.draft = drafted(json!({ "base": "branch" })).draft;
            state.draft.as_mut().unwrap().comments[0].parent = parent.map(str::to_owned);
            for comment in state.open.iter_mut().flat_map(|r| &mut r.comments).filter(|c| c.id == "rc-5") {
                comment.status = status;
            }
            Arc::new(Mutex::new(state))
        };
        for parent in [None, Some("rc-5")] {
            let (view, cx) = open(cx, Fake { changes: changed(2), reviews: state(parent, Open), ..Fake::default() });
            of_gap_machine(&view, cx);
            view.update(cx, |v, cx| v.set_overview(true, cx));
            view.update_in(cx, |v, window, cx| v.edit_draft("rc-d1", window, cx)).unwrap();
            type_into_composer(&view, cx, "half a thought");
            for status in [Open, Dismissed, Sent] {
                read_after_a_gap(&view, cx, Fake { changes: changed(2), reviews: state(parent, status), ..Fake::default() });
                still_typing(&view, cx, &format!("on {parent:?}, {status:?}"));
            }
        }
    }
}
