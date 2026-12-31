//! The Drive view (`{ "view": "drive" }`, owned by the drive feature): a project picker over
//! every machine's projects, the project's folders and documents as a tree, and the open
//! document in the reader. It is the Drive page and can open in any pane. Reads go through the
//! `drive.*` ops on the background executor, and `drive.changed` (counted in `daemon.rs`) reads
//! the open project and document again. An HTML document shows in a web view where ktrlr can
//! embed one (`web`), and as source elsewhere.

mod actions;
mod browser;
mod code;
mod comments;
pub mod data;
mod dialogs;
mod drag;
mod export;
pub mod images;
mod memories;
pub mod memory_data;
mod memory_form;
mod memory_query;
mod picture;
mod search;
mod table;
mod upload;
pub mod web;
mod words;
mod zoom;

pub(crate) use actions::{Suggest, agent_choices};
pub(crate) use comments::{Quoted, quoted};
pub(crate) use dialogs::{DialogEvent, SendToAgentDialog};

use crate::markdown::{doc_links, fences, mermaid, reader};
use crate::ui::Load;
use crate::ui::tokens;
use std::cell::Cell;
use std::collections::HashSet;
use std::rc::Rc;
use std::sync::Arc;

use gpui::prelude::FluentBuilder as _;
use gpui::*;
use gpui_base::TextViewState;
use ktrlr_shell::action::ShellAction;
use serde_json::{Value, json};

use crate::daemon::Move;
use crate::sessions::calls::SessionCalls;
use crate::settings::{color as c, z};
use crate::sharing::threads::{Source, Threads};
use crate::ui::list_nav::{self, ByKeyboard, Nav, nav_key};
use crate::ui::side_width::{Side, SideWidth, Size, Spec};
use crate::ui::{self, Icon, MenuEntry, Select, SelectEvent, SelectItem, file_tree, row_window, sidebar_icons};
pub use actions::path_text;
use actions::{Action, Facts, Target};
pub use data::{Backend, DaemonBackend, NoDaemon};
use data::{Document, Entry, Kind, Moved, Project, Projects, ReadError, WriteError};
use dialogs::{MoveDialog, NameDialog};

pub const VIEW: &str = "drive";

/// A file tree row, as `ui::tree::FILES` draws it (a fold chevron, indent guides). Not a session tree's row: those are `ui::tree::SESSIONS`.
const ROW_HEIGHT: f32 = ui::tree::ROW_HEIGHT;
/// The tree folds away from the reader's top bar. Narrower than `min` and the project picker
/// clips its name; the reader keeps at least 40% of the view.
const TREE: Spec = Spec { key: "drive.tree", side: Side::Left, default: Size::Px(ui::shell::SIDEBAR), min: 180.0, max_share: 0.6 };
/// The view's top row: a bar under the page bar, so its line meets the Code sidebar's filter row.
const TOP_BAR_HEIGHT: f32 = crate::ui::shell::BAR;
/// The note above an HTML document's source, a fixed row so the source never moves under it.
const NOTE_ROW_HEIGHT: f32 = 30.0;
/// The raw text a table's Text view shows: one `drive.read` page.
const TEXT_PAGE: u64 = 2 * 1024 * 1024;
const TABLE_FILTER_WIDTH: f32 = 180.0;
/// How many files the tree's Recent section lists.
const RECENT: usize = 8;
/// Well inside `file.watch`'s ten-minute lease, so one late renewal does not end the watch.
const FILE_LEASE_RENEWAL: std::time::Duration = std::time::Duration::from_secs(4 * 60);
/// The hover group of a tree or Recent row: its "..." button shows while the row is hovered.
const ROW: &str = "drive-row";
/// The hover group of the Files heading.
const HEADING: &str = "drive-heading";

/// What the view tells the window: the document it shows, so a pane keeps it across a restart.
#[derive(Clone, Debug, PartialEq)]
pub enum DriveEvent {
    Opened {
        project: String,
        path: Option<String>,
        title: Option<String>,
    },
    /// The open document no longer exists: it was deleted, or renamed by something that left no move to follow.
    /// The view has cleared it. The window closes a pane that was made for the document.
    Gone {
        project: String,
        path: String,
    },
    /// The page took the keyboard (a click in it). AppKit delivers that click to the web view, so
    /// the pane's own mouse listener never sees it.
    Focused,
    /// A diagram card's full-screen button: the window shows diagram `index`, whose text is `source`.
    ShowDiagram {
        index: usize,
        source: String,
    },
    /// The view asks the window to run a command for the person (the delete confirm is the window's).
    Run {
        name: &'static str,
        args: Value,
    },
    /// A toast built by the view, with actions of its own.
    Toast(Value),
    /// A toast: what a menu pick did, or why it failed.
    Notice {
        title: String,
        body: String,
        error: bool,
    },
}

/// The answer to a Drive write command: the op's reply, or its refusal.
pub type Reply = Box<dyn FnOnce(Result<Value, String>)>;

impl EventEmitter<DriveEvent> for DriveView {}

/// The tree's rows by place in the listing. A large project lists tens of thousands of files, too many to walk on
/// every scroll frame (t-oz7opq7f), so the view keeps them until the listing or the folds change.
#[derive(Clone, Default)]
struct TreeIndex {
    key: Option<(u64, u64)>,
    rows: Rc<Vec<usize>>,
    recent: Rc<Vec<usize>>,
}

/// The same for the same folded folders in any order.
fn folds_key(folded: &HashSet<String>) -> u64 {
    use std::hash::{BuildHasher, BuildHasherDefault, DefaultHasher};
    let hasher = BuildHasherDefault::<DefaultHasher>::default();
    folded.iter().map(|path| hasher.hash_one(path)).fold(folded.len() as u64, u64::wrapping_add)
}

pub struct DriveView {
    /// The window's machine scope the picker was last filled for: a change refills it and leaves a project out of scope.
    scope_seen: crate::machine_scope::Scope,
    /// Set for a linked file outside Drive (`machine`, absolute `path`): the view reads only that file, with no tree and no Drive actions.
    file: Option<(String, String)>,
    /// The `file.changed` count of the linked file at its last read: a read again when it moves.
    file_seen: u64,
    /// Renews the linked file's watch on its machine while the view is open.
    _file_lease: Option<Task<()>>,
    /// Set until the view's first draw or until something needs it sooner, with the `drive_document_named` count of its document.
    /// It reads nothing until then: a relaunch restores every session's documents, and the ones nobody looks at filled the queue
    /// the shown one waits in (t-04bkriaq).
    waiting: Option<u64>,
    backend: Arc<dyn Backend>,
    projects: Load<Projects>,
    project: Option<String>,
    entries: Load<Vec<Entry>>,
    folded: HashSet<String>,
    path: Option<String>,
    document: Option<Load<Document>>,
    markdown: Option<Entity<TextViewState>>,
    /// Paints the search's words once the reader's parse lands, which changes the state without this view.
    markdown_watch: Option<Subscription>,
    /// Where the shown document's links point, as `drive.resolve` answered.
    links: doc_links::Links,
    /// The glossary terms the shown document uses (`glossary.match`), and the tip over each mark.
    terms: Vec<data::Term>,
    term_tips: doc_links::Tips,
    /// What the document's `use:` glossary fences list: its used terms, then the named ones it does not use.
    listed_terms: crate::markdown::glossary::Known,
    search: search::Search,
    find: Option<search::Find>,
    comments: comments::Comments,
    /// A file that is not Markdown, by its path: a new path gets a new editor, for its language.
    code: Option<(String, Entity<gpui_base::input::EditorState>)>,
    /// The open CSV or TSV file's table.
    table: Option<Entity<table::TableView>>,
    /// The open table shown as its raw text instead, by path, and the file's size.
    table_text: Option<(String, u64)>,
    picker: Entity<Select>,
    menu: Option<OpenMenu>,
    /// The top bar's item that shows its confirmation (`Copied`, `Saved`) for a moment after a pick.
    flash: Option<Action>,
    _flash: Option<Task<()>>,
    /// Stands in for the native save dialog, which a test cannot answer.
    save_chooser: Option<Rc<dyn Fn(&std::path::Path, &str) -> Option<std::path::PathBuf>>>,
    dialog: Option<ActionDialog>,
    /// Stands in for the daemon's sessions and chats, which are process-wide state a test cannot own.
    #[cfg(test)]
    agent_source: Option<Rc<dyn Fn() -> (std::collections::BTreeMap<String, Value>, bool)>>,
    /// The session whose space holds this reader: Send suggests it first.
    beside: Option<String>,
    /// The comment threads of the share whose tab holds this reader. They take the place of the person's own drafts, which no guest sees.
    share_threads: Option<(Entity<Threads>, Subscription)>,
    /// That share, by the app's id.
    share: Option<String>,
    /// Where the "..." buttons were drawn, so their menu hangs from them.
    anchors: ui::Anchors,
    /// F2 renames the open document only while this view has the keyboard.
    focus: FocusHandle,
    /// The `drive.changed` counts this view last read at: the project list's and the shown project's.
    seen: (u64, u64),
    /// `daemon::machines_left` when this view last read the project list.
    machines_left_seen: u64,
    /// `daemon::drive_document_changes` for the shown document when this view last read it.
    document_seen: u64,
    /// The last read of the shown document failed or did not find it, and it still shows because a comment on it is being typed.
    document_held: bool,
    /// How far into the daemon's log of moves this view has read, so each move reaches it once.
    moves_cursor: u64,
    /// `daemon::connects()` when this view last read everything: a reconnect reads it all again.
    connects: u64,
    /// Whether the app's daemon is still starting: a read that failed then is shown as loading, since the connect reads it
    /// again. The daemon's state is one per process, so a test sets its own.
    daemon_starting: fn() -> bool,
    /// The reader pane's width on the last frame, which centers the text column.
    pane_width: Rc<Cell<Pixels>>,
    /// An image's boxes being drawn and its scroll.
    marking: picture::Marking,
    /// The reader's text column, which sizes the diagram cards.
    column_width: mermaid::card::ColumnWidth,
    tree: SideWidth,
    /// Whether the page bar's sidebar button folds this view's tree; otherwise the view draws its own toggle.
    page_bar_folds_tree: bool,
    /// The project's Memories page, shown in the reader's place while it is open.
    memories: memories::Memories,
    /// The tree's Recent and Files sections, folded to their headers.
    recent_folded: bool,
    files_folded: bool,
    scroll: ScrollHandle,
    /// A Files row to scroll into view on the next frame, by its place in the rows: only the rows near the scroll are
    /// built, so the frame builds the ones around it first.
    reveal_row: Cell<Option<usize>>,
    /// Counts the listings read into `entries`, which keys `tree_index`.
    listing: u64,
    tree_index: std::cell::RefCell<TreeIndex>,
    /// Takes the tree's keys: focused only while the tree has the keyboard, so the reader, the
    /// search field and the dialogs keep their own arrows.
    tree_focus: FocusHandle,
    /// The file or folder (by path) the arrow keys are on; the document follows `path`, not this.
    cursor: Option<String>,
    by_keyboard: ByKeyboard,
    /// The open HTML document's web view, where ktrlr can make one.
    web: Option<WebSlot>,
    /// Where the web view was last painted, in window coordinates: the page reports its selection from its own corner.
    web_bounds: Rc<Cell<Option<Bounds<Pixels>>>>,
    web_factory: web::WebFactory,
    /// The root's `window_blur`: with it the window shows its own backdrop behind the page's frame.
    window_blur: bool,
    _subscriptions: Vec<Subscription>,
    _watch: Task<()>,
}

struct OpenMenu {
    target: Target,
    at: ui::MenuAt,
    /// The reader's More actions menu, which has the Markdown items and shows their confirmation in place.
    top_bar: bool,
    list: ui::MenuList,
}

/// What a name dialog is for, and the project it acts on.
enum DialogOp {
    NewFolder { dir: String },
    Rename { path: String },
    Move { path: String },
    Send { path: String },
    SendComments { path: String },
}

/// The dialog's entity. The view owns it and its events; the window draws it (`DriveView::open_dialog`).
enum DialogEntity {
    Name(Entity<NameDialog>),
    Move(Entity<MoveDialog>),
    Send(Entity<SendToAgentDialog>),
}

impl DialogEntity {
    fn view(&self) -> AnyView {
        match self {
            DialogEntity::Name(e) => e.clone().into(),
            DialogEntity::Move(e) => e.clone().into(),
            DialogEntity::Send(e) => e.clone().into(),
        }
    }

    fn fail(&self, message: String, cx: &mut App) {
        match self {
            DialogEntity::Name(e) => e.update(cx, |d, cx| d.fail(message, cx)),
            DialogEntity::Move(e) => e.update(cx, |d, cx| d.fail(message, cx)),
            DialogEntity::Send(e) => e.update(cx, |d, cx| d.fail(message, cx)),
        }
    }
}

struct ActionDialog {
    project: String,
    op: DialogOp,
    entity: DialogEntity,
    _events: Subscription,
}

/// One call to a write op.
enum Write {
    Mkdir(String),
    Move { path: String, to: String, rename: bool },
    Delete { path: String, kind: Kind },
}

enum Wrote {
    Made { path: String, created: Vec<String> },
    Moved(Moved),
    Deleted { path: String, kind: Kind },
}

impl Wrote {
    /// What a window command answers: the fields of the op's own reply, with the project as the caller gave it.
    fn reply(&self, project: &str) -> Value {
        match self {
            Wrote::Made { path, created } => json!({ "project": project, "path": path, "created": created }),
            Wrote::Moved(m) => json!({ "project": project, "from": m.from, "to": m.to, "kind": m.kind.word(), "moved": m.moved }),
            Wrote::Deleted { path, kind } => json!({ "project": project, "path": path, "kind": kind.word() }),
        }
    }
}

/// A web view and the document it shows, by project and path.
struct WebSlot {
    project: String,
    path: String,
    surface: Box<dyn web::WebSurface>,
    /// The document's `modified` when the page last loaded it: a read that finds another one reloads.
    modified: String,
    /// Hands the pages' requests to open another document to the view.
    _opens: Task<()>,
    /// Hands the comment script's messages to the view.
    _page: Task<()>,
    _focus: Subscription,
}

impl crate::ui::side_width::OwnSidebar for DriveView {
    fn fold_sidebar(&mut self, hidden: Option<bool>, cx: &mut Context<Self>) {
        self.fold_tree(hidden, cx);
    }

    #[cfg(test)]
    fn sidebar_hidden(&self) -> bool {
        self.tree.hidden()
    }
}

impl DriveView {
    /// `props` is the pane's: `project` and `path` to open, both optional, or `machine` and `file` for a file outside Drive.
    pub fn new(backend: Arc<dyn Backend>, props: &Value, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let picker = cx.new(|cx| {
            let mut select = Select::new("drive-project", window, cx);
            select.set_placeholder(words::pick_placeholder(), cx);
            select.set_empty_text(words::none_yet(), cx);
            select.set_leading_icon(Some(Icon::Folder));
            select.set_compact(true);
            select.searchable(words::search_placeholder(), None, window, cx);
            select
        });
        let weak = cx.entity().downgrade();
        let (search, search_change) = search::Search::new(window, cx);
        let subscriptions = vec![
            search_change,
            cx.subscribe_in(&picker, window, |this, _, event: &SelectEvent, window, cx| {
                let SelectEvent::Change(item) = event;
                this.open(Some(item.value.to_string()), None, window, cx);
            }),
            cx.intercept_keystrokes(move |event, window, cx| {
                let Some(this) = weak.upgrade() else { return };
                let picker = this.read(cx).picker.clone();
                if picker.read(cx).has_focus(window, cx) && picker.update(cx, |s, cx| s.handle_key(&event.keystroke, window, cx)) {
                    cx.stop_propagation();
                    return;
                }
                if this.update(cx, |this, cx| this.search_key(&event.keystroke, window, cx) || this.comment_key(&event.keystroke, window, cx)) {
                    cx.stop_propagation();
                }
            }),
        ];
        // Tests call `changed` themselves (`daemon::watch_view`).
        let watch = crate::daemon::watch_view_in(window, cx, |this, window, cx| this.changed(window, cx));
        let file = props["file"].as_str().map(|path| (props["machine"].as_str().unwrap_or(crate::daemon::LOCAL_MACHINE).to_owned(), path.to_owned()));
        let text = |key: &str| props[key].as_str().filter(|_| file.is_none()).map(str::to_owned);
        let project = text("project");
        let path = text("path").filter(|_| project.is_some());
        let named = project.as_deref().zip(path.as_deref()).map_or(0, |(project, path)| crate::daemon::drive_document_named(project, path));
        DriveView {
            file,
            file_seen: 0,
            _file_lease: None,
            waiting: Some(named),
            backend,
            projects: Load::Loading,
            scope_seen: crate::machine_scope::get(),
            project,
            entries: Load::Loading,
            folded: HashSet::new(),
            path,
            document: None,
            markdown: None,
            markdown_watch: None,
            links: doc_links::Links::default(),
            terms: Vec::new(),
            term_tips: doc_links::Tips::default(),
            listed_terms: crate::markdown::glossary::Known::default(),
            search,
            find: None,
            comments: comments::Comments::new(),
            code: None,
            table: None,
            table_text: None,
            picker,
            menu: None,
            flash: None,
            _flash: None,
            save_chooser: None,
            #[cfg(test)]
            agent_source: None,
            beside: None,
            share_threads: None,
            share: None,
            dialog: None,
            anchors: ui::Anchors::default(),
            focus: cx.focus_handle(),
            tree_focus: cx.focus_handle(),
            cursor: None,
            by_keyboard: ByKeyboard::default(),
            seen: (0, 0),
            machines_left_seen: 0,
            document_seen: 0,
            document_held: false,
            moves_cursor: crate::daemon::drive_moves_now(),
            connects: crate::daemon::connects(),
            daemon_starting: || crate::daemon::status().state == "starting",
            pane_width: Rc::new(Cell::new(px(0.0))),
            marking: picture::Marking::default(),
            column_width: mermaid::card::ColumnWidth::default(),
            tree: SideWidth::load(TREE),
            page_bar_folds_tree: false,
            memories: memories::Memories::new(),
            recent_folded: false,
            files_folded: false,
            scroll: ScrollHandle::new(),
            reveal_row: Cell::new(None),
            listing: 0,
            tree_index: Default::default(),
            web: None,
            web_bounds: Rc::default(),
            web_factory: web::create,
            window_blur: false,
            _subscriptions: subscriptions,
            _watch: watch,
        }
    }

    /// Reads what the view shows when it is first drawn, or when something needs it before that.
    pub fn start(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.waiting.take().is_none() {
            return;
        }
        self.connects = crate::daemon::connects();
        if self.file.is_some() {
            self._file_lease = Some(cx.spawn(async move |this, cx| {
                loop {
                    cx.background_executor().timer(FILE_LEASE_RENEWAL).await;
                    if this.update(cx, |this, cx| this.watch_file(cx)).is_err() {
                        break;
                    }
                }
            }));
            return self.read_file(window, cx);
        }
        self.load_projects(window, cx);
        // Not through `open`: with no document it says "Opened" without a title, and the pane's tab would lose its name.
        self.load_entries(window, cx);
        // `read` opens a document only when it is not the open one.
        if let Some(path) = self.path.take() {
            self.read(path, window, cx);
        }
    }

    #[cfg(test)]
    pub fn is_waiting(&self) -> bool {
        self.waiting.is_some()
    }

    fn load<T: Send + Sync + 'static>(
        &self,
        window: &Window,
        cx: &mut Context<Self>,
        work: impl FnOnce(Arc<dyn Backend>) -> T + Send + 'static,
        done: impl FnOnce(&mut Self, T, &mut Window, &mut Context<Self>) + 'static,
    ) {
        let backend = self.backend.clone();
        let fetch = crate::daemon::spawn_calls(cx.background_executor(), move || work(backend));
        cx.spawn_in(window, async move |this, cx| {
            let result = fetch.await;
            this.update_in(cx, |this, window, cx| done(this, result, window, cx)).ok();
        })
        .detach();
    }

    fn load_projects(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.seen.0 = crate::daemon::drive_changes(None);
        self.machines_left_seen = crate::daemon::machines_left();
        // A failed list is read again on any daemon news (`changed`): marked as loading, it is not asked again while
        // this read runs.
        if !matches!(self.projects, Load::Ready(_)) {
            self.projects = Load::Loading;
        }
        self.load(
            window,
            cx,
            |b| b.projects(),
            |this, result, window, cx| {
                this.projects = match result {
                    Ok(projects) => Load::Ready(projects),
                    Err(e) => Load::Failed(e.into()),
                };
                this.fill_picker(cx);
                // With no project asked for, the first one opens, so the page never starts empty.
                if this.project.is_none()
                    && let Load::Ready(p) = &this.projects
                    && let Some(first) = in_scope(&p.projects).first().map(|p| p.id.clone())
                {
                    this.open(Some(first), None, window, cx);
                }
                // A pane restored with its project opens it before the project list says what scope it has.
                if this.memories.list_unread() {
                    this.load_memories(window, cx);
                }
                cx.notify();
            },
        );
    }

    fn fill_picker(&mut self, cx: &mut Context<Self>) {
        let Load::Ready(projects) = &self.projects else { return };
        // A direct link can name a project outside the window's current filter.
        let mut shown = in_scope(&projects.projects);
        if let Some(project) = projects.projects.iter().find(|p| Some(p.id.as_str()) == self.project.as_deref())
            && !shown.contains(&project)
        {
            shown.push(project);
        }
        let many = !crate::machine_scope::one_machine() && shown.iter().any(|p| p.machine != crate::daemon::LOCAL_MACHINE);
        let items: Vec<SelectItem> = shown
            .into_iter()
            .map(|p| {
                let count = format!("{} {}", p.documents, if p.documents == 1 { "document" } else { "documents" });
                let detail = if many { format!("{} · {count}", p.machine) } else { count };
                SelectItem::new(p.id.clone(), p.name.clone()).detail(detail).keywords([p.machine.clone()]).group(words::group_label(p.kind))
            })
            .collect();
        let listed = self.project.as_ref().and_then(|id| items.iter().find(|i| i.value.as_ref() == id).cloned());
        // A machine that does not answer lists no projects, but the open one's tree still shows, so the header keeps its name.
        let selected = listed.or_else(|| {
            let shown = self.picker.read(cx).selected().filter(|item| Some(item.value.as_ref()) == self.project.as_deref());
            shown.filter(|_| self.missing_project().is_none()).cloned()
        });
        self.picker.update(cx, |s, cx| {
            s.set_items(items, cx);
            s.set_selected(selected, cx);
        });
    }

    /// A new machine scope refills the picker, and a project on another machine gives way to the first in scope.
    /// A linked file outside Drive keeps showing: someone opened that file.
    fn follow_scope(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let scope = crate::machine_scope::get();
        // Until the projects are listed there is no machine to compare with: the change counts once they are.
        if scope == self.scope_seen || self.file.is_some() || !matches!(self.projects, Load::Ready(_)) {
            return;
        }
        self.scope_seen = scope.clone();
        self.fill_picker(cx);
        let Load::Ready(projects) = &self.projects else { return };
        let shown = self.project.as_ref().and_then(|id| projects.projects.iter().find(|p| &p.id == id));
        if shown.is_some_and(|p| !scope.shows(Some(&p.machine))) {
            let first = in_scope(&projects.projects).first().map(|p| p.id.clone());
            match first {
                Some(first) => self.open(Some(first), None, window, cx),
                None => {
                    self.project = None;
                    self.path = None;
                    self.document = None;
                    self.markdown = None;
                    self.fill_picker(cx);
                }
            }
        }
    }

    /// Opens the project picker's list, as a click on it does.
    pub fn open_picker(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.picker.update(cx, |s, cx| s.open("", window, cx));
    }

    /// Shows `project` (else the one shown) and opens `path` in it, if given. What `drive.open` asks for.
    pub fn open(&mut self, project: Option<String>, path: Option<String>, window: &mut Window, cx: &mut Context<Self>) {
        self.start(window, cx);
        let project = project.or_else(|| self.project.clone());
        let Some(project) = project else { return };
        if self.project.as_deref() != Some(&project) || matches!(self.entries, Load::Failed(_)) {
            self.project = Some(project.clone());
            self.entries = Load::Loading;
            self.folded.clear();
            self.path = None;
            self.document = None;
            self.markdown = None;
            self.markdown_watch = None;
            self.find = None;
            self.forget_comments(cx);
            self.code = None;
            self.table = None;
            self.table_text = None;
            self.web = None;
            self.fill_picker(cx);
            self.load_entries(window, cx);
            self.load_memories(window, cx);
            self.search_project_changed(window, cx);
        }
        match path {
            Some(path) => self.open_path(path, window, cx),
            None => {
                cx.emit(DriveEvent::Opened { project, path: self.path.clone(), title: self.title() });
                cx.notify();
            }
        }
    }

    fn load_entries(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(project) = self.project.clone() else { return };
        self.seen.1 = crate::daemon::drive_changes(Some(&project));
        if !matches!(self.entries, Load::Ready(_)) {
            self.entries = Load::Loading;
        }
        let asked = project.clone();
        self.load(
            window,
            cx,
            move |b| b.list(&project),
            move |this, result, _, cx| {
                if this.project.as_deref() != Some(&asked) {
                    return;
                }
                let first = !matches!(this.entries, Load::Ready(_));
                this.entries = match result {
                    Ok(mut entries) => {
                        data::sort_tree(&mut entries);
                        this.listing += 1;
                        Load::Ready(entries)
                    }
                    Err(e) => Load::Failed(e.into()),
                };
                // A pane restored with a document, or one opened before the list came, shows it once the tree is there.
                if first {
                    this.reveal_open_document();
                }
                cx.notify();
            },
        );
    }

    /// Opens a document the person or a command picked: it takes the reader back from the Memories page.
    fn open_path(&mut self, path: String, window: &mut Window, cx: &mut Context<Self>) {
        self.memories.open = false;
        self.read(path, window, cx);
    }

    fn read(&mut self, path: String, window: &mut Window, cx: &mut Context<Self>) {
        let Some(project) = self.project.clone() else { return };
        if self.find.as_ref().is_some_and(|f| !f.is_for(&path)) {
            self.drop_find(cx);
        }
        // A failed read is tried again on any daemon news (`changed`): marked as loading, it is not asked again while
        // this one runs.
        if self.path.as_deref() != Some(&path) || matches!(self.document, Some(Load::Failed(_))) {
            self.document = Some(Load::Loading);
        }
        self.document_held = false;
        let opens = self.path.as_deref() != Some(&path);
        self.path = Some(path.clone());
        // Only a newly opened document unfolds the tree: a read again after a change leaves the person's folds alone.
        if opens {
            self.reveal_open_document();
        }
        self.document_seen = crate::daemon::drive_document_changes(&project, &path);
        if table::is_table(&path) && data::parse_file_folder(&project).is_none() {
            return self.read_table(project, path, window, cx);
        }
        let (asked_project, asked_path) = (project.clone(), path.clone());
        self.load(
            window,
            cx,
            move |b| {
                // The list runs in the same job, so a document counts as gone only when a read said "not found" and a
                // list that loaded does not have it: an offline machine fails both and is not read as a delete.
                match b.read(&project, &path) {
                    Err(ReadError::NotFound(_)) if matches!(b.list(&project), Ok(entries) if entries.iter().all(|e| e.path != path)) => Err(None),
                    other => other.map_err(Some),
                }
            },
            move |this, result, window, cx| {
                if this.project.as_deref() != Some(&asked_project) || this.path.as_deref() != Some(&asked_path) {
                    return;
                }
                match result {
                    // The comment box needs the document it is on: the text stays readable under it, and the read
                    // that failed is made again on the next news and when the box closes.
                    Err(_) if this.typing_comment_on(&asked_project, &asked_path, cx) => {
                        this.document_held = true;
                        return cx.notify();
                    }
                    Err(None) => return this.document_gone(asked_project, asked_path, window, cx),
                    Ok(doc) => {
                        this.show_document(doc, window, cx);
                        this.sync_comments(window, cx);
                    }
                    Err(Some(e)) => {
                        this.document = Some(Load::Failed(e.message().to_owned().into()));
                        this.forget_comments(cx);
                    }
                }
                cx.emit(DriveEvent::Opened { project: asked_project, path: Some(asked_path), title: this.title() });
                cx.notify();
            },
        );
        cx.notify();
    }

    /// Opens a CSV or TSV file as a table: the first answer has the first screen of cells. A read again after the file
    /// changed keeps the table and its scroll, and gives it the new first screen.
    fn read_table(&mut self, project: String, path: String, window: &mut Window, cx: &mut Context<Self>) {
        let (asked_project, asked_path) = (project.clone(), path.clone());
        self.load(
            window,
            cx,
            move |b| match b.table(&project, &path, &table::first_ask()) {
                Err(ReadError::NotFound(_)) if matches!(b.list(&project), Ok(entries) if entries.iter().all(|e| e.path != path)) => Err(None),
                other => other.map_err(Some),
            },
            move |this, result, window, cx| {
                if this.project.as_deref() != Some(&asked_project) || this.path.as_deref() != Some(&asked_path) {
                    return;
                }
                match result {
                    Err(None) => return this.document_gone(asked_project, asked_path, window, cx),
                    Ok(reply) => {
                        this.show_table(asked_project.clone(), asked_path.clone(), reply, window, cx);
                        this.sync_comments(window, cx);
                    }
                    Err(Some(e)) => {
                        this.document = Some(Load::Failed(e.message().to_owned().into()));
                        this.forget_comments(cx);
                    }
                }
                cx.emit(DriveEvent::Opened { project: asked_project, path: Some(asked_path), title: this.title() });
                cx.notify();
            },
        );
        cx.notify();
    }

    fn show_table(&mut self, project: String, path: String, reply: table::Reply, window: &mut Window, cx: &mut Context<Self>) {
        self.web = None;
        self.markdown = None;
        self.markdown_watch = None;
        let changed = !matches!(&self.document, Some(Load::Ready(d)) if d.project == project && d.path == path && d.modified == reply.modified);
        let doc = Document {
            project: project.clone(),
            path: path.clone(),
            kind: Kind::Other,
            title: None,
            front_matter: None,
            body_line: 1,
            body: String::new(),
            modified: reply.modified.clone(),
            pixels: None,
        };
        match self.table.clone().filter(|t| t.read(cx).project() == project && t.read(cx).path() == path) {
            Some(shown) => {
                if changed {
                    shown.update(cx, |t, cx| t.reload(reply, cx));
                    if self.table_text.is_some() {
                        self.show_table_text(true, window, cx);
                    }
                }
            }
            None => {
                let backend = self.backend.clone();
                self.table = Some(cx.new(|cx| table::TableView::new(backend, project, path, reply, window, cx)));
                self.table_text = None;
                self.code = None;
            }
        }
        self.document = Some(Load::Ready(doc));
    }

    /// Shows the open table as its raw text (its first page, at most 2 MiB), or as the table again.
    fn show_table_text(&mut self, text: bool, window: &mut Window, cx: &mut Context<Self>) {
        let Some(shown) = self.table.clone() else { return };
        if !text {
            self.table_text = None;
            return cx.notify();
        }
        let (project, path) = (shown.read(cx).project().to_owned(), shown.read(cx).path().to_owned());
        self.table_text = Some((path.clone(), 0));
        self.code = None;
        let asked = path.clone();
        self.load(
            window,
            cx,
            move |b| b.read_page(&project, &path, 0, TEXT_PAGE),
            move |this, result, window, cx| {
                if this.table_text.as_ref().is_none_or(|(p, _)| *p != asked) {
                    return;
                }
                let (text, size) = match result {
                    Ok(page) => page,
                    Err(e) => (e.message().to_owned(), 0),
                };
                this.table_text = Some((asked.clone(), size));
                this.code = Some((asked.clone(), code::code_state(&text, &asked, window, cx)));
                cx.notify();
            },
        );
        cx.notify();
    }

    /// The table's controls for the top bar: what it holds, its filter, and Table or Text.
    fn table_controls(&self, table: &Entity<table::TableView>, cx: &mut Context<Self>) -> AnyElement {
        let text = self.table_text.is_some();
        let status = table.read(cx).status();
        let mode = |id: &'static str, label: &'static str, on: bool, to_text: bool| {
            ui::segment(id, label, None, on).debug_selector(move || id.into()).on_click(cx.listener(move |this, _, window, cx| this.show_table_text(to_text, window, cx)))
        };
        div()
            .flex()
            .flex_none()
            .items_center()
            .gap(z(12.0))
            .child(div().flex_none().text_size(z(tokens::text::DETAIL)).text_color(c("dim")).debug_selector(|| "drive-table-status".into()).child(status))
            .when(!text, |d| d.child(div().w(z(TABLE_FILTER_WIDTH)).child(ui::search_field(table.read(cx).filter_input()))))
            .child(ui::segmented().child(mode("drive-table-mode-table", "Table", !text, false)).child(mode("drive-table-mode-text", "Text", text, true)))
            .into_any_element()
    }

    /// `drive.table_show` on the open table, which leaves the Text view for it.
    pub fn table_show(&mut self, args: &Value, window: &mut Window, cx: &mut Context<Self>) -> Result<Value, String> {
        let table = self.table.clone().filter(|_| matches!(&self.document, Some(Load::Ready(d)) if table::is_table(&d.path))).ok_or("No table is open: open a .csv or .tsv file first")?;
        if self.table_text.is_some() {
            self.show_table_text(false, window, cx);
        }
        table.update(cx, |t, cx| t.show(args, window, cx))
    }

    /// The table of the shown document, when it is one.
    fn shown_table(&self, doc: &Document, cx: &App) -> Option<Entity<table::TableView>> {
        self.table.clone().filter(|t| {
            let t = t.read(cx);
            t.project() == doc.project && t.path() == doc.path
        })
    }

    fn document_gone(&mut self, project: String, path: String, window: &mut Window, cx: &mut Context<Self>) {
        self.path = None;
        self.document = None;
        self.markdown = None;
        self.table = None;
        self.table_text = None;
        self.code = None;
        self.web = None;
        self.forget_comments(cx);
        self.load_entries(window, cx);
        cx.emit(DriveEvent::Gone { project: project.clone(), path });
        cx.emit(DriveEvent::Opened { project, path: None, title: None });
        cx.notify();
    }

    /// Follows documents and folders that moved: the open document, and the folders the tree has folded, keep
    /// pointing at the same things under their new paths. A folder that moved takes what is under it along.
    pub fn follow(&mut self, moves: &[Move], window: &mut Window, cx: &mut Context<Self>) {
        let mut followed = false;
        for mv in moves {
            if let Some(open) = self.path.as_mut()
                && let Some(to) = rewritten(open, mv)
            {
                self.comments.follow(open, &to);
                *open = to;
                followed = true;
            }
            self.folded = self.folded.drain().map(|dir| rewritten(&dir, mv).unwrap_or(dir)).collect();
        }
        if followed && let Some(path) = self.path.clone() {
            self.load_entries(window, cx);
            self.read(path, window, cx);
            self.fetch_comments(window, cx);
        }
        cx.notify();
    }

    pub fn project(&self) -> Option<&str> {
        self.project.as_deref()
    }

    /// The document the reader shows.
    pub fn open_document(&self) -> Option<&str> {
        self.path.as_deref()
    }

    fn entry(&self, path: &str) -> Option<&Entry> {
        match &self.entries {
            Load::Ready(entries) => entries.iter().find(|e| e.path == path),
            _ => None,
        }
    }

    #[cfg(test)]
    pub(crate) fn dialog_open(&self) -> bool {
        self.dialog.is_some()
    }

    /// The open dialog's view. It fills its parent with a scrim, so the window draws it at its root, where it
    /// dims everything and not only this pane.
    pub fn open_dialog(&self) -> Option<AnyView> {
        self.dialog.as_ref().map(|open| open.entity.view())
    }

    /// Whether the tree lists `path` as a folder.
    pub fn is_folder(&self, path: &str) -> bool {
        self.entry(path).is_some_and(|e| e.kind == Kind::Dir)
    }

    /// The open document counts too: it can be missing from a listing that is still loading.
    fn document_kind(&self, path: &str) -> Option<Kind> {
        match (self.entry(path), &self.document) {
            (Some(entry), _) => Some(entry.kind),
            (None, Some(Load::Ready(doc))) if doc.path == path => Some(doc.kind),
            _ => None,
        }
    }

    fn has_children(&self, folder: &str) -> bool {
        match &self.entries {
            Load::Ready(entries) => entries.iter().any(|e| e.path.strip_prefix(folder).is_some_and(|rest| rest.starts_with('/'))),
            _ => false,
        }
    }

    /// The shown project when the project list has loaded and no machine that answered has it: a stale or mistyped
    /// id, which no Retry and no reconnect can load. A project of a machine that did not answer is not missing.
    /// A failed read to show: none while the daemon is still starting, whose connect reads it again.
    fn shown_failure<'a, T>(&self, load: &'a Load<T>) -> Option<&'a SharedString> {
        match load {
            Load::Failed(e) if !(self.daemon_starting)() => Some(e),
            _ => None,
        }
    }

    fn missing_project(&self) -> Option<&str> {
        let id = self.project.as_deref()?;
        let Load::Ready(projects) = &self.projects else { return None };
        let machine = id.split_once('/').map_or(crate::daemon::LOCAL_MACHINE, |(m, _)| m);
        let known = projects.projects.iter().any(|p| p.id == id) || projects.unreachable.iter().any(|(m, _)| m == machine);
        (!known).then_some(id)
    }

    fn project_record(&self, id: &str) -> Option<&Project> {
        match &self.projects {
            Load::Ready(p) => p.projects.iter().find(|p| p.id == id),
            _ => None,
        }
    }

    /// What the menu and the path commands know about a project. The machine comes from the id when the list
    /// has not loaded, so a remote project is never taken for a local one.
    fn facts(&self, project: &str, has_children: bool) -> Facts {
        let record = self.project_record(project);
        let machine = record.map_or_else(|| project.split_once('/').map_or(crate::daemon::LOCAL_MACHINE, |(machine, _)| machine).to_owned(), |p| p.machine.clone());
        let link = crate::daemon::with_machines(|m| m.items.get(&machine).cloned());
        Facts {
            local: machine == crate::daemon::LOCAL_MACHINE,
            root: record.and_then(|p| p.root.clone()),
            offline: offline_text(&machine, link.as_ref()),
            has_children,
            markdown: false,
            html: false,
            shareable: false,
            open_document: self.path.is_some(),
            machine,
        }
    }

    fn target_facts(&self, target: &Target) -> Option<Facts> {
        let project = self.project.as_deref()?;
        let kind = match target {
            Target::Document(path) => self.document_kind(path),
            _ => None,
        };
        let markdown = kind == Some(Kind::Markdown);
        let html = kind == Some(Kind::Html);
        Some(Facts { markdown, html, shareable: markdown || html, ..self.facts(project, matches!(target, Target::Folder(path) if self.has_children(path))) })
    }

    fn project_name(&self, id: &str) -> String {
        self.project_record(id).map_or_else(|| id.rsplit_once("/drive/").map_or(id, |(_, name)| name).to_owned(), |p| p.name.clone())
    }

    fn open_menu(&mut self, target: Target, at: ui::MenuAt, window: &mut Window, cx: &mut Context<Self>) {
        self.menu = Some(OpenMenu { target, at, top_bar: false, list: ui::MenuList::default() });
        // The menu's keys come through this view's key handler.
        if !self.focus.contains_focused(window, cx) {
            window.focus(&self.focus, cx);
        }
        cx.notify();
    }

    fn open_top_bar_menu(&mut self, target: Target, at: ui::MenuAt, window: &mut Window, cx: &mut Context<Self>) {
        self.open_menu(target, at, window, cx);
        if let Some(open) = &mut self.menu {
            open.top_bar = true;
        }
    }

    /// A right click: the target's menu at the pointer, and not the page's.
    fn context_menu(&self, target: Target, cx: &mut Context<Self>) -> impl Fn(&MouseDownEvent, &mut Window, &mut App) + 'static {
        cx.listener(move |this, event: &MouseDownEvent, window, cx| {
            cx.stop_propagation();
            this.open_menu(target.clone(), ui::MenuAt::Pointer(event.position), window, cx);
        })
    }

    fn menu_entries(&self, open: &OpenMenu) -> Option<Vec<MenuEntry>> {
        let facts = self.target_facts(&open.target)?;
        let entries = actions::entries(&open.target, &facts, open.top_bar);
        Some(match self.flash.filter(|_| open.top_bar) {
            Some(done) => actions::flashed(entries, done),
            None => entries,
        })
    }

    /// What picking a row of the open menu does, by click or by Enter.
    fn pick_menu(&mut self, id: &str, window: &mut Window, cx: &mut Context<Self>) {
        let Some(target) = self.menu.as_ref().map(|m| m.target.clone()) else { return };
        if let Some(action) = actions::parse(id) {
            self.run_action(action, &target, window, cx);
        }
        cx.notify();
    }

    /// Closes the menu after a pick. The top bar's Markdown items stay on screen to say Copied or Saved.
    fn close_after_pick(&mut self, cx: &mut Context<Self>) {
        if self.flash.is_none() {
            self.menu = None;
            cx.notify();
        }
    }

    /// A key press while a menu is open. Answers whether the menu took it.
    fn menu_key(&mut self, keystroke: &Keystroke, window: &mut Window, cx: &mut Context<Self>) -> bool {
        let Some(entries) = self.menu.as_ref().and_then(|open| self.menu_entries(open)) else { return false };
        let Some(open) = &mut self.menu else { return false };
        match open.list.handle_key(keystroke, &entries) {
            ui::MenuKey::Pick(id) => {
                self.pick_menu(&id, window, cx);
                self.close_after_pick(cx);
            }
            ui::MenuKey::Dismiss => self.menu = None,
            ui::MenuKey::Handled => {}
            ui::MenuKey::Ignored => return false,
        }
        cx.notify();
        true
    }

    fn render_menu(&self, cx: &mut Context<Self>) -> Option<AnyElement> {
        let open = self.menu.as_ref()?;
        let entries = self.menu_entries(open)?;
        let after_pick = cx.listener(|this, _: &(), _, cx| this.close_after_pick(cx));
        Some(
            ui::menu("drive-menu", open.at, &open.list, entries, cx.listener(|this, id: &SharedString, window, cx| this.pick_menu(id, window, cx)), move |window, cx| after_pick(&(), window, cx))
                .into_any_element(),
        )
    }

    fn notice(&self, title: &str, body: &str, error: bool, cx: &mut Context<Self>) {
        cx.emit(DriveEvent::Notice { title: title.to_owned(), body: body.to_owned(), error });
    }

    fn run_action(&mut self, action: Action, target: &Target, window: &mut Window, cx: &mut Context<Self>) {
        let Some(project) = self.project.clone() else { return };
        let path = target.path().to_owned();
        match action {
            Action::NewFolder => self.open_new_folder(Some(path), window, cx),
            Action::Rename => self.open_rename(path, window, cx),
            Action::Move => self.open_move(path, window, cx),
            Action::Send => self.open_send(path, window, cx),
            Action::Reveal => {
                if let Err(e) = self.reveal(&project, &path) {
                    self.notice("Could not reveal it", &e, true, cx);
                }
            }
            Action::CopyPath => match self.copy_path(&project, &path, cx) {
                Ok(_) => self.notice("Copied the path", "", false, cx),
                Err(e) => self.notice("Could not copy the path", &e, true, cx),
            },
            Action::OpenInTerminal => {
                let facts = self.facts(&project, false);
                let Some(root) = facts.root.as_deref() else { return self.notice("Couldn't open a terminal", actions::NO_ROOT, true, cx) };
                let folder = match target {
                    Target::Document(_) => path.rsplit_once('/').map_or("", |(dir, _)| dir),
                    Target::Folder(_) | Target::Root => &path,
                };
                cx.emit(DriveEvent::Run { name: "space.new", args: json!({ "folder": actions::join(root, folder), "machine": facts.machine }) });
            }
            Action::OpenInEditor => {
                let facts = self.facts(&project, false);
                let Some(root) = facts.root.as_deref() else { return self.notice("Couldn't open the file", actions::NO_ROOT, true, cx) };
                cx.emit(DriveEvent::Run { name: "file.edit", args: json!({ "file": actions::join(root, &path), "machine": facts.machine }) });
            }
            Action::OpenInBrowser => {
                if !matches!(target, Target::Document(_)) || self.document_kind(&path) != Some(Kind::Html) {
                    return;
                }
                let result = actions::browser_path(&self.facts(&project, false), &path).and_then(|path| crate::links::open_path(std::path::Path::new(&path)));
                if let Err(e) = result {
                    self.notice("Could not open in browser", &e, true, cx);
                }
            }
            Action::CopyRelativePath => {
                self.copy_relative_path(&path, cx);
                self.notice("Copied the relative path", "", false, cx);
            }
            Action::CopyMarkdown => self.copy_markdown(project, path, window, cx),
            Action::SaveMarkdown => self.save_markdown(project, path, window, cx),
            Action::CopyShareLink => self.copy_share_link(project, path, window, cx),
            Action::Delete => cx.emit(DriveEvent::Run { name: "drive.delete", args: json!({ "project": project, "path": path }) }),
            Action::EditTags => {
                let id = if path.is_empty() { project } else { format!("{project}/{path}") };
                cx.emit(DriveEvent::Run { name: "drive.edit", args: json!({ "id": id }) });
            }
            Action::CollapseAll => self.collapse_all(cx),
            Action::ExpandAll => self.expand_all(cx),
            Action::CollapseToOpen => self.show_in_tree(None, true, window, cx),
            Action::ShowInTree => self.show_in_tree(Some(path), false, window, cx),
        }
    }

    /// Copy as Markdown: the file's exact bytes, front matter kept, as text on the clipboard. The daemon of the
    /// project's machine sends them, so another machine's document copies too.
    pub fn copy_markdown(&mut self, project: String, path: String, window: &mut Window, cx: &mut Context<Self>) {
        let (fetch_project, fetch_path) = (project.clone(), path.clone());
        self.load(
            window,
            cx,
            move |b| b.file(&fetch_project, &fetch_path),
            move |this, result, _, cx| {
                let failed = |this: &Self, why: &str, cx: &mut Context<Self>| this.notice(&format!("Could not copy {path}."), why, true, cx);
                match result {
                    Ok(file) => match String::from_utf8(file.bytes) {
                        Ok(text) => {
                            cx.write_to_clipboard(ClipboardItem::new_string(text));
                            this.confirm_export(Action::CopyMarkdown, "Copied as Markdown", cx);
                        }
                        Err(_) => failed(this, "", cx),
                    },
                    Err(e) => failed(this, &file_error_text(e), cx),
                }
            },
        );
    }

    /// Copy share link: `cloud.share` pushes the document from its machine through the hub and answers the read
    /// link, which goes on the clipboard. The app never talks to Ktrlr Cloud itself.
    pub fn copy_share_link(&mut self, project: String, path: String, window: &mut Window, cx: &mut Context<Self>) {
        self.load(
            window,
            cx,
            move |b| b.share(&project, &path),
            move |this, result, _, cx| match result {
                Ok(url) => {
                    cx.write_to_clipboard(ClipboardItem::new_string(url));
                    this.confirm_export(Action::CopyShareLink, "Copied the share link", cx);
                }
                Err(e) => this.notice("Couldn't share it", &e.message, true, cx),
            },
        );
    }

    /// Save as Markdown: the same bytes, written where the person chooses in the save dialog. The file lands on
    /// this computer, whichever machine the document is on. A cancelled dialog does nothing.
    pub fn save_markdown(&mut self, project: String, path: String, window: &mut Window, cx: &mut Context<Self>) {
        let (fetch_project, fetch_path) = (project, path.clone());
        self.load(
            window,
            cx,
            move |b| b.file(&fetch_project, &fetch_path),
            move |this, result, window, cx| {
                let file = match result {
                    Ok(file) => file,
                    Err(e) => return this.notice(&format!("Could not export {path}."), &file_error_text(e), true, cx),
                };
                let name = path.rsplit('/').next().unwrap_or(&path).to_owned();
                let dir = export::home_dir();
                let chosen = match this.save_chooser.clone() {
                    Some(choose) => {
                        let answer = choose(&dir, &name);
                        this.finish_save(&file.bytes, &dir, &name, &path, Ok(answer), cx);
                        return;
                    }
                    None => cx.prompt_for_new_path(&dir, Some(&name)),
                };
                cx.spawn_in(window, async move |this, cx| {
                    let answer = chosen.await;
                    this.update(cx, |this, cx| {
                        let answer = match answer {
                            Ok(answer) => answer.map_err(|e| e.to_string()),
                            Err(_) => Err("the save dialog closed".to_owned()),
                        };
                        this.finish_save(&file.bytes, &dir, &name, &path, answer, cx);
                    })
                    .ok();
                })
                .detach();
            },
        );
    }

    fn finish_save(&mut self, bytes: &[u8], dir: &std::path::Path, name: &str, path: &str, chosen: Result<Option<std::path::PathBuf>, String>, cx: &mut Context<Self>) {
        let saved = chosen.map_err(|e| e.to_string()).and_then(|answer| export::save_markdown(bytes, dir, name, |_, _| answer).map_err(|e| e.to_string()));
        match saved {
            Ok(Some(_)) => self.confirm_export(Action::SaveMarkdown, "Saved as Markdown", cx),
            Ok(None) => {}
            Err(why) => self.notice(&format!("Could not export {path}."), &why, true, cx),
        }
    }

    /// Says a copy or save worked: in the top bar's open menu the item's own label does it for a moment, with
    /// the menu closing after; with no such menu a toast does.
    fn confirm_export(&mut self, action: Action, toast: &str, cx: &mut Context<Self>) {
        if !self.menu.as_ref().is_some_and(|m| m.top_bar) {
            return self.notice(toast, "", false, cx);
        }
        self.flash = Some(action);
        self._flash = Some(cx.spawn(async move |this, cx| {
            cx.background_executor().timer(actions::FLASH).await;
            this.update(cx, |this, cx| {
                this.flash = None;
                if this.menu.as_ref().is_some_and(|m| m.top_bar) {
                    this.menu = None;
                }
                cx.notify();
            })
            .ok();
        }));
        cx.notify();
    }

    /// `drive.reveal`: the item selected in the system's file manager. Only the computer the person sits at has
    /// the file.
    pub fn reveal(&self, project: &str, path: &str) -> Result<Value, String> {
        let facts = self.facts(project, false);
        if !facts.local {
            return Err(format!("On {}", facts.machine));
        }
        let root = facts.root.ok_or(actions::NO_ROOT)?;
        let abs = actions::join(&root, path);
        crate::links::reveal_path(std::path::Path::new(&abs))?;
        Ok(json!({ "path": abs }))
    }

    /// `drive.copy_path`: the absolute path on the project's machine to the clipboard, which it answers as `text`.
    pub fn copy_path(&self, project: &str, path: &str, cx: &mut App) -> Result<Value, String> {
        let text = actions::copy_path_text(&self.facts(project, false), path).ok_or(actions::NO_ROOT)?;
        cx.write_to_clipboard(ClipboardItem::new_string(text.clone()));
        Ok(json!({ "text": text }))
    }

    /// Copy relative path: the path inside the project, the same on every machine, so it needs no root.
    pub fn copy_relative_path(&self, path: &str, cx: &mut App) -> Value {
        cx.write_to_clipboard(ClipboardItem::new_string(path.to_owned()));
        json!({ "text": path })
    }

    /// Opens New folder inside `dir` (a folder of the project; empty or none: its top).
    pub fn open_new_folder(&mut self, dir: Option<String>, window: &mut Window, cx: &mut Context<Self>) {
        let (Some(project), None) = (self.project.clone(), &self.dialog) else { return };
        let dir = dir.unwrap_or_default();
        let place = if dir.is_empty() { format!("At the top of {}", self.project_name(&project)) } else { format!("Inside {dir}") };
        let entity = cx.new(|cx| NameDialog::new_folder(place, window, cx));
        let events = cx.subscribe_in(&entity, window, |this, _, event: &DialogEvent, window, cx| this.dialog_answered(event, window, cx));
        self.show_dialog(project, DialogOp::NewFolder { dir }, DialogEntity::Name(entity), events, cx);
    }

    /// Opens Rename on `path`, with its file name in the field.
    pub fn open_rename(&mut self, path: String, window: &mut Window, cx: &mut Context<Self>) {
        let (Some(project), None) = (self.project.clone(), &self.dialog) else { return };
        let folder = self.is_folder(&path);
        let name = path.rsplit('/').next().unwrap_or(&path).to_owned();
        let entity = cx.new(|cx| NameDialog::rename(&name, folder, window, cx));
        let events = cx.subscribe_in(&entity, window, |this, _, event: &DialogEvent, window, cx| this.dialog_answered(event, window, cx));
        self.show_dialog(project, DialogOp::Rename { path }, DialogEntity::Name(entity), events, cx);
    }

    /// Opens Move to for `path`: the project's folders, the one it is in marked.
    pub fn open_move(&mut self, path: String, window: &mut Window, cx: &mut Context<Self>) {
        let (Some(project), None) = (self.project.clone(), &self.dialog) else { return };
        let entries: &[Entry] = match &self.entries {
            Load::Ready(entries) => entries,
            _ => &[],
        };
        let (folder, name) = (self.is_folder(&path), path.rsplit('/').next().unwrap_or(&path).to_owned());
        let target = if folder { Target::Folder(path.clone()) } else { Target::Document(path.clone()) };
        let parent = path.rsplit_once('/').map_or("", |(parent, _)| parent);
        let choices = actions::move_choices(entries, &target, parent, &self.project_name(&project));
        let entity = cx.new(|cx| MoveDialog::new(&name, folder, choices, window, cx));
        let events = cx.subscribe_in(&entity, window, |this, _, event: &DialogEvent, window, cx| this.dialog_answered(event, window, cx));
        self.show_dialog(project, DialogOp::Move { path }, DialogEntity::Move(entity), events, cx);
    }

    /// The sessions and chats Send to agent can offer, as the daemon lists them, and whether the app knows more
    /// than one machine.
    fn agent_items(&self) -> (std::collections::BTreeMap<String, Value>, bool) {
        #[cfg(test)]
        if let Some(source) = &self.agent_source {
            return source();
        }
        let items = crate::daemon::with_sessions(|s| s.items.clone());
        let linked = crate::daemon::with_machines(|m| m.list());
        let many = crate::tasks_view::many_machines(&items, &linked);
        (items, many)
    }

    /// Which agents a send of a document in `project` suggests: the one this reader sits beside, then the project's.
    pub(super) fn suggest(&self, project: &str) -> actions::Suggest {
        let project = self.project_record(project).and_then(|p| {
            let kind = match p.kind {
                data::ProjectKind::Repo => actions::SuggestProject::Repo(p.name.clone()),
                data::ProjectKind::Workspace => actions::SuggestProject::Workspace(p.name.clone()),
                data::ProjectKind::Shared | data::ProjectKind::Personal => return None,
            };
            Some((p.machine.clone(), kind))
        });
        actions::Suggest { beside: self.beside.clone(), project }
    }

    /// The window names the session whose space holds this reader, if any.
    pub fn set_beside(&mut self, session: Option<String>) {
        self.beside = session;
    }

    pub fn beside(&self) -> Option<&str> {
        self.beside.as_deref()
    }

    /// This reader is in the tab of the hosted share `share`: on the share's project it shows the threads the guests see.
    pub fn show_share_threads(&mut self, share: &str, calls: Arc<dyn SessionCalls>, window: &mut Window, cx: &mut Context<Self>) {
        let home = self.focus.clone();
        let threads = cx.new(|cx| Threads::new(Source::Hosted(share.to_owned()), calls, home, cx));
        let watch = cx.observe_in(&threads, window, |this, threads, window, cx| {
            if this.document_held
                && !threads.read(cx).is_writing()
                && let Some(path) = this.path.clone()
            {
                this.read(path, window, cx);
            }
            this.comments.mark_dirty();
            this.paint_marks(cx);
            cx.notify();
        });
        self.share = Some(share.to_owned());
        self.share_threads = Some((threads, watch));
        self.comments.mark_dirty();
        self.paint_marks(cx);
    }

    /// The share's threads, while the reader is on the project the share shows.
    fn threads(&self) -> Option<&Entity<Threads>> {
        let (threads, _) = self.share_threads.as_ref().filter(|_| self.file.is_none())?;
        let shows = |share: &crate::sharing::Share| share.documents_project.is_some() && share.documents_project == self.project;
        crate::daemon::with_shares(|shares| shares.get(self.share.as_deref()?).filter(|share| !share.is_over()).is_some_and(shows).then_some(threads))
    }

    /// Gives the threads the document and the text the reader has now.
    fn sync_threads(&self, cx: &mut Context<Self>) {
        let Some((threads, _)) = &self.share_threads else { return };
        let shown = self.threads().is_some();
        let doc = match (&self.document, &self.markdown) {
            (Some(Load::Ready(doc)), Some(state)) if shown && doc.kind == Kind::Markdown && self.path.as_deref() == Some(&doc.path) => Some((doc, state)),
            _ => None,
        };
        threads.update(cx, |threads, cx| {
            threads.open(doc.map(|(doc, _)| doc.path.as_str()), cx);
            if let Some((doc, state)) = doc {
                threads.set_text(state, reader::with_header(&header(doc), "").len(), &doc.body, doc.body_line, cx);
            }
        });
    }

    /// Opens Send to agent for the document at `path`.
    pub fn open_send(&mut self, path: String, window: &mut Window, cx: &mut Context<Self>) {
        let (Some(project), None) = (self.project.clone(), &self.dialog) else { return };
        let (items, many) = self.agent_items();
        let choices = actions::agent_choices(&items, many, Some(&self.facts(&project, false).machine), &self.suggest(&project));
        let name = path.rsplit('/').next().unwrap_or(&path).to_owned();
        let entity = cx.new(|cx| SendToAgentDialog::new(&name, choices, window, cx));
        let events = cx.subscribe_in(&entity, window, |this, _, event: &DialogEvent, window, cx| this.dialog_answered(event, window, cx));
        self.show_dialog(project, DialogOp::Send { path }, DialogEntity::Send(entity), events, cx);
    }

    /// Sends `session` the line that points at the document, with no `force`: an agent that is waiting on a
    /// prompt refuses it and `after` gets the daemon's words. A session of another machine than the document's
    /// is refused here, since the path means nothing there.
    fn send_to_agent(
        &mut self,
        project: String,
        path: String,
        session: String,
        window: &mut Window,
        cx: &mut Context<Self>,
        after: impl FnOnce(&mut Self, Result<String, String>, &mut Window, &mut Context<Self>) + 'static,
    ) {
        let (items, _) = self.agent_items();
        let facts = self.facts(&project, false);
        if actions::session_machine(&items, &session) != facts.machine {
            return after(self, Err(format!("The document is on {}", facts.machine)), window, cx);
        }
        let Some(root) = facts.root else { return after(self, Err(actions::NO_ROOT.to_owned()), window, cx) };
        let text = actions::send_text(&root, &path);
        let label = items.get(&session).and_then(|i| i["name"].as_str()).filter(|n| !n.is_empty()).unwrap_or(&session).to_owned();
        self.load(window, cx, move |b| b.send(&session, &text).map(|()| label), move |this, result, window, cx| after(this, result.map_err(|e| e.message), window, cx));
    }

    /// `drive.send` with a session: the document's path to that agent, the reply to `done`.
    pub fn send(&mut self, project: String, path: String, session: String, done: Reply, toast: bool, window: &mut Window, cx: &mut Context<Self>) {
        let reply = json!({ "project": project, "path": path, "session": session });
        self.send_to_agent(project, path, session, window, cx, move |this, result, _, cx| match result {
            Ok(label) => {
                if toast {
                    this.notice(&format!("Sent to {label}"), "", false, cx);
                }
                done(Ok(reply));
            }
            Err(message) => {
                if toast {
                    this.notice("Couldn't do that", &message, true, cx);
                }
                done(Err(message));
            }
        });
    }

    fn show_dialog(&mut self, project: String, op: DialogOp, entity: DialogEntity, events: Subscription, cx: &mut Context<Self>) {
        self.menu = None;
        self.dialog = Some(ActionDialog { project, op, entity, _events: events });
        cx.notify();
    }

    fn close_dialog(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.dialog.take().is_some() {
            self.focus.focus(window, cx);
            cx.notify();
        }
    }

    fn dialog_answered(&mut self, event: &DialogEvent, window: &mut Window, cx: &mut Context<Self>) {
        let DialogEvent::Submit(value) = event else { return self.close_dialog(window, cx) };
        let Some(open) = &self.dialog else { return };
        if let DialogOp::SendComments { path } = &open.op {
            let (project, path) = (open.project.clone(), path.clone());
            let note = match &open.entity {
                DialogEntity::Send(dialog) => dialog.read(cx).note(cx),
                _ => None,
            };
            return self.send_comments_to(project, path, value.clone(), note, window, cx, |this, result, window, cx| {
                this.close_dialog(window, cx);
                this.send_comments_toast(result, cx);
            });
        }
        if let DialogOp::Send { path } = &open.op {
            let (project, path, session) = (open.project.clone(), path.clone(), value.clone());
            return self.send_to_agent(project, path, session, window, cx, |this, result, window, cx| match result {
                Ok(label) => {
                    this.close_dialog(window, cx);
                    this.notice(&format!("Sent to {label}"), "", false, cx);
                }
                Err(message) => {
                    if let Some(open) = &this.dialog {
                        open.entity.fail(message, cx);
                    }
                }
            });
        }
        let (project, op) = match &open.op {
            DialogOp::NewFolder { dir } => (open.project.clone(), Write::Mkdir(child_path(dir, value))),
            DialogOp::Rename { path } => (open.project.clone(), Write::Move { path: path.clone(), to: sibling_path(path, value), rename: true }),
            DialogOp::Move { path } => (open.project.clone(), Write::Move { path: path.clone(), to: child_path(value, path.rsplit('/').next().unwrap_or(path)), rename: false }),
            DialogOp::Send { .. } | DialogOp::SendComments { .. } => return,
        };
        self.write(project, op, window, cx, |this, result, window, cx| match result {
            Ok(_) => this.close_dialog(window, cx),
            Err(e) => {
                if let Some(open) = &this.dialog {
                    open.entity.fail(e.message, cx);
                }
            }
        });
    }

    /// Calls a write op off the UI thread. A reply that moved or removed something is applied to this view at
    /// once, and `after` sees the answer. Every other pane and window learns of it from `drive.changed`.
    fn write(&mut self, project: String, op: Write, window: &mut Window, cx: &mut Context<Self>, after: impl FnOnce(&mut Self, Result<Wrote, WriteError>, &mut Window, &mut Context<Self>) + 'static) {
        let asked = project.clone();
        self.load(
            window,
            cx,
            move |b| match op {
                Write::Mkdir(path) => b.mkdir(&project, &path).map(|created| Wrote::Made { path, created }),
                Write::Move { path, to, rename } => b.move_to(&project, &path, &to, rename).map(Wrote::Moved),
                Write::Delete { path, kind } => b.delete(&project, &path).map(|()| Wrote::Deleted { path, kind }),
            },
            move |this, result, window, cx| {
                if let Ok(wrote) = &result {
                    this.settle(&asked, wrote, window, cx);
                }
                after(this, result, window, cx);
            },
        );
    }

    fn settle(&mut self, project: &str, wrote: &Wrote, window: &mut Window, cx: &mut Context<Self>) {
        if self.project.as_deref() != Some(project) {
            return;
        }
        match wrote {
            Wrote::Moved(m) if m.moved => self.follow(&[Move { from: m.from.clone(), to: m.to.clone() }], window, cx),
            Wrote::Made { created, .. } => {
                for path in created {
                    self.folded.retain(|dir| !(path == dir || path.starts_with(&format!("{dir}/"))));
                }
            }
            // The open document reads again and finds it gone: the same path an outside delete takes.
            Wrote::Deleted { path, .. } => {
                if let Some(open) = self.path.clone().filter(|open| open == path || open.starts_with(&format!("{path}/"))) {
                    self.read(open, window, cx);
                }
            }
            Wrote::Moved(_) => {}
        }
        self.load_entries(window, cx);
    }

    /// Runs a write for a window command: the op's reply to `done`. `toast` also shows a refusal, for a key, a mod
    /// or a menu that has nobody to read the reply; `ktrlr do` reads it and gets no toast.
    fn command_write(&mut self, project: String, op: Write, done: Reply, toast: bool, window: &mut Window, cx: &mut Context<Self>) {
        let echo = project.clone();
        self.write(project, op, window, cx, move |this, result, _, cx| match result {
            Ok(wrote) => done(Ok(wrote.reply(&echo))),
            Err(e) => {
                if toast {
                    this.notice("Couldn't do that", &e.message, true, cx);
                }
                done(Err(e.message));
            }
        });
    }

    /// `drive.mkdir`: the folder at `path`, and every missing folder above it.
    pub fn make_folder(&mut self, project: String, path: String, done: Reply, toast: bool, window: &mut Window, cx: &mut Context<Self>) {
        self.command_write(project, Write::Mkdir(path.trim().trim_end_matches('/').to_owned()), done, toast, window, cx);
    }

    /// `drive.rename`: `path` keeps its folder and takes `name`.
    pub fn rename(&mut self, project: String, path: String, name: String, done: Reply, toast: bool, window: &mut Window, cx: &mut Context<Self>) {
        let to = sibling_path(&path, name.trim());
        self.command_write(project, Write::Move { path, to, rename: true }, done, toast, window, cx);
    }

    /// `drive.move`: `path` goes to `to`, a path that includes its name.
    pub fn move_to(&mut self, project: String, path: String, to: String, done: Reply, toast: bool, window: &mut Window, cx: &mut Context<Self>) {
        let to = to.trim().trim_matches('/').to_owned();
        self.command_write(project, Write::Move { path, to, rename: false }, done, toast, window, cx);
    }

    /// `drive.delete`: removes the document or the empty folder for good. The confirm is the window's.
    pub fn delete(&mut self, project: String, path: String, done: Reply, toast: bool, window: &mut Window, cx: &mut Context<Self>) {
        let kind = self.entry(&path).map_or(Kind::Other, |e| e.kind);
        self.command_write(project, Write::Delete { path, kind }, done, toast, window, cx);
    }

    /// Shows an HTML document in a web view, a new one when it is another document than the view's.
    /// Without one (no embedding on this platform, or the view failed) its source shows in the code view.
    fn show_document(&mut self, doc: Document, window: &mut Window, cx: &mut Context<Self>) {
        match doc.kind {
            Kind::Html => self.show_html(&doc, window, cx),
            Kind::Image => {
                self.web = None;
                self.marking.follow(&doc.project, &doc.path);
            }
            Kind::Other => {
                self.web = None;
                match &self.code {
                    Some((path, state)) if *path == doc.path => state.update(cx, |s, cx| s.set_value(doc.body.clone(), window, cx)),
                    _ => self.code = Some((doc.path.clone(), code::code_state(&doc.body, &doc.path, window, cx))),
                }
            }
            _ => {
                self.web = None;
                let text = reader::document(&header(&doc), &doc.body);
                match &self.markdown {
                    Some(state) => state.update(cx, |s, cx| s.set_text(&text, cx)),
                    None => {
                        let state = reader::state(&text, cx);
                        self.markdown_watch = Some(cx.observe(&state, |this, _, cx| this.reader_changed(cx)));
                        self.markdown = Some(state);
                    }
                }
                self.ask_for_diagrams(&doc.body, cx);
                self.resolve_links(&doc, window, cx);
                self.ask_terms(&doc, window, cx);
            }
        }
        let markdown = doc.kind == Kind::Markdown;
        self.document = Some(Load::Ready(doc));
        if markdown {
            self.paint_marks(cx);
        }
    }

    /// Asks where the document's wikilinks and relative links point. A linked file is no Drive
    /// document, so its links stay unasked and draw as they are written.
    fn resolve_links(&mut self, doc: &Document, window: &mut Window, cx: &mut Context<Self>) {
        let same = matches!(&self.document, Some(Load::Ready(shown)) if shown.project == doc.project && shown.path == doc.path);
        if !same {
            self.links.clear();
        }
        if self.file.is_some() {
            return;
        }
        let (names, paths) = doc_links::scan(&doc.body);
        if names.is_empty() && paths.is_empty() {
            return;
        }
        let (project, from) = (doc.project.clone(), doc.path.clone());
        let asked = (project.clone(), from.clone());
        self.load(
            window,
            cx,
            move |b| b.resolve(&project, &from, &names, &paths),
            move |this, result, _, cx| {
                if this.path.as_deref() != Some(asked.1.as_str()) || this.project.as_deref() != Some(asked.0.as_str()) {
                    return;
                }
                // A failed ask leaves the links as written, not broken: the daemon did not say they point nowhere.
                let Ok(resolved) = result else { return };
                this.links.set(resolved.names.into_iter().map(|(name, target)| (doc_links::wiki_url(&name), target)).chain(resolved.paths));
                if let Some(state) = &this.markdown {
                    state.update(cx, |s, cx| s.invalidate_inline_layout(cx));
                }
                cx.notify();
            },
        );
    }

    /// Asks which glossary terms the document uses, so the reader marks them. A linked file is no
    /// Drive document and has no project glossary.
    fn ask_terms(&mut self, doc: &Document, window: &mut Window, cx: &mut Context<Self>) {
        let same = matches!(&self.document, Some(Load::Ready(shown)) if shown.project == doc.project && shown.path == doc.path);
        if !same {
            self.set_terms(Vec::new(), Vec::new(), cx);
        }
        if self.file.is_some() {
            return;
        }
        let (project, path) = (doc.project.clone(), doc.path.clone());
        let asked = (project.clone(), path.clone());
        let names = data::named_terms(&doc.body);
        self.load(
            window,
            cx,
            move |b| {
                let used = b.terms(&project, &path)?;
                // A failed define only leaves the named terms undefined in the block.
                let named = if names.is_empty() { Vec::new() } else { b.define(&project, &path, &names).unwrap_or_default() };
                Ok((used, named))
            },
            move |this, result: Result<(Vec<data::Term>, Vec<data::Term>), ReadError>, _, cx| {
                if this.path.as_deref() != Some(asked.1.as_str()) || this.project.as_deref() != Some(asked.0.as_str()) {
                    return;
                }
                // A failed ask keeps the marks there are: the next read asks again.
                let Ok((used, named)) = result else { return };
                this.set_terms(used, named, cx);
            },
        );
    }

    fn set_terms(&mut self, terms: Vec<data::Term>, named: Vec<data::Term>, cx: &mut Context<Self>) {
        let listed = |t: &data::Term| crate::markdown::glossary::Listed { term: t.term.clone(), aliases: t.aliases.clone(), short: t.short.clone() };
        let mut all: Vec<_> = terms.iter().map(listed).collect();
        all.extend(named.iter().filter(|n| !terms.iter().any(|t| t.term == n.term)).map(listed));
        self.listed_terms.set(all);
        if let Some(state) = &self.markdown {
            state.update(cx, |s, cx| s.invalidate_inline_layout(cx));
        }
        if self.terms == terms {
            cx.notify();
            return;
        }
        self.term_tips.set(terms.iter().enumerate().map(|(n, t)| (crate::markdown::glossary::url(n), t.tip())).collect());
        self.terms = terms;
        self.comments.dirty = true;
        self.paint_marks(cx);
        cx.notify();
    }

    /// What the reader needs to draw and follow the shown document's links.
    fn link_wiring(&self, cx: &mut Context<Self>) -> doc_links::Wiring {
        let this = cx.weak_entity();
        let open: doc_links::Open = Arc::new(move |project, path, window, cx| {
            this.update(cx, |this, cx| this.open(Some(project), Some(path), window, cx)).ok();
        });
        let machine = match (&self.file, &self.project) {
            (Some((machine, _)), _) => Some(machine.clone()),
            (None, Some(project)) => crate::address::machine(project).map(str::to_owned),
            (None, None) => None,
        };
        doc_links::Wiring { links: self.links.clone(), open, terms: self.term_tips.clone(), machine }
    }

    /// Reads the linked file of a file view again, and asks its machine to tell when it changes.
    fn read_file(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some((machine, path)) = self.file.clone() else { return };
        self.connects = crate::daemon::connects();
        self.file_seen = crate::daemon::file_changes(&machine, &path);
        self.watch_file(cx);
        if !matches!(self.document, Some(Load::Ready(_))) {
            self.document = Some(Load::Loading);
        }
        self.load(
            window,
            cx,
            move |b| b.read_file(&machine, &path),
            |this, result, window, cx| {
                match result {
                    Ok(doc) => this.show_document(doc, window, cx),
                    Err(e) => this.document = Some(Load::Failed(e.message().to_owned().into())),
                }
                cx.notify();
            },
        );
        cx.notify();
    }

    /// Starts or renews the linked file's watch. A failure only costs live updates, so it is logged, not shown.
    fn watch_file(&mut self, cx: &mut Context<Self>) {
        let Some((machine, path)) = self.file.clone() else { return };
        let backend = self.backend.clone();
        crate::daemon::spawn_calls(cx.background_executor(), move || {
            if let Err(e) = backend.watch_file(&machine, &path) {
                tracing::debug!(%machine, %path, error = %e, "cannot watch the linked file");
            }
        })
        .detach();
    }

    fn show_html(&mut self, doc: &Document, window: &mut Window, cx: &mut Context<Self>) {
        match self.web.as_mut().filter(|web| web.project == doc.project && web.path == doc.path) {
            // Only the document's own change reloads it: this read also runs for an asset's change.
            Some(web) if web.modified != doc.modified => {
                web.modified.clone_from(&doc.modified);
                web.surface.reload();
            }
            Some(_) => {}
            None => self.web = self.make_surface(&doc.project, &doc.path, window, cx, &doc.modified),
        }
        if self.web.is_some() {
            self.markdown = None;
            self.code = None;
            return;
        }
        match &self.code {
            Some((path, state)) if *path == doc.path => state.update(cx, |s, cx| s.set_value(doc.body.clone(), window, cx)),
            _ => self.code = Some((doc.path.clone(), code::code_state(&doc.body, &doc.path, window, cx))),
        }
    }

    fn make_surface(&mut self, project: &str, path: &str, window: &mut Window, cx: &mut Context<Self>, modified: &str) -> Option<WebSlot> {
        let (opens, requests) = async_channel::unbounded::<String>();
        let (said, page_messages) = async_channel::unbounded::<web::bridge::PageMessage>();
        let events = web::WebEvents {
            open_document: Box::new(move |path| {
                opens.try_send(path).ok();
            }),
            page: Box::new(move |message| {
                said.try_send(message).ok();
            }),
        };
        let surface = (self.web_factory)(&self.backend, project, path, events, window, cx)?;
        // The page asks from inside WebKit's delegate: the view reads on the next turn, never inside that call.
        let opens = cx.spawn_in(window, async move |this, cx| {
            while let Ok(path) = requests.recv().await {
                if this.update_in(cx, |this, window, cx| this.read(path, window, cx)).is_err() {
                    break;
                }
            }
        });
        let page = cx.spawn_in(window, async move |this, cx| {
            while let Ok(message) = page_messages.recv().await {
                if this.update_in(cx, |this, window, cx| this.page_message(message, window, cx)).is_err() {
                    break;
                }
            }
        });
        let focus = cx.on_focus(&surface.focus_handle(), window, |_, _, cx| cx.emit(DriveEvent::Focused));
        Some(WebSlot { project: project.to_owned(), path: path.to_owned(), surface, modified: modified.to_owned(), _opens: opens, _page: page, _focus: focus })
    }

    /// Writes a PNG of the open HTML document's page to `out`, then calls `done`.
    pub fn snapshot(&self, out: std::path::PathBuf, cx: &mut App, done: Box<dyn FnOnce(Result<(), String>)>) {
        match &self.web {
            Some(web) => web.surface.snapshot(out, cx, done),
            None => done(Err("no HTML document on screen".to_owned())),
        }
    }

    pub fn shows_web_view(&self) -> bool {
        self.web.is_some()
    }

    /// The open document's Markdown, when it is one.
    fn markdown_body(&self) -> Option<&str> {
        match &self.document {
            Some(Load::Ready(doc)) if doc.kind == Kind::Markdown => Some(&doc.body),
            _ => None,
        }
    }

    pub fn shows_markdown(&self) -> bool {
        self.markdown_body().is_some()
    }

    /// Starts every Mermaid fence of a document rendering, in order, so the diagrams below the
    /// fold are ready before they scroll in.
    fn ask_for_diagrams(&self, body: &str, cx: &mut Context<Self>) {
        let waiting = cx.entity_id();
        for fence in fences::mermaid_fences(body) {
            mermaid::Diagrams::get(cx, &fence.source, waiting);
        }
    }

    /// The props of the `diagram` view for the open document's `index`-th Mermaid fence, which is
    /// what the full-screen overlay holds. `source` is the fence's text when the caller has it
    /// already (the card's button), else it is read from the document.
    pub fn diagram_props(&self, index: usize, source: Option<String>) -> Result<Value, String> {
        let body = self.markdown_body().ok_or("no Markdown document on screen")?;
        let source = match source {
            Some(source) => source,
            None => fences::mermaid_fences(body).into_iter().nth(index).map(|fence| fence.source).ok_or_else(|| format!("no diagram {index}"))?,
        };
        Ok(serde_json::json!({
            "project": self.project,
            "path": self.path,
            "index": index,
            "source": source,
        }))
    }

    /// `drive.diagrams`: where each Mermaid fence of the open Markdown document stands, and the SVG
    /// text of every ready one by its index.
    pub fn diagrams(&self, cx: &mut Context<Self>) -> Result<(Value, Vec<(usize, Arc<str>)>), String> {
        let body = self.markdown_body().ok_or("no Markdown document on screen")?.to_owned();
        let waiting = cx.entity_id();
        let (mut diagrams, mut svgs) = (Vec::new(), Vec::new());
        for fence in fences::mermaid_fences(&body) {
            let (_, entry) = mermaid::Diagrams::get(cx, &fence.source, waiting);
            let mut report = serde_json::json!({ "index": fence.index, "line": fence.line });
            match entry {
                mermaid::Entry::Pending => report["state"] = "pending".into(),
                mermaid::Entry::Ready { size, text, .. } => {
                    report["state"] = "ready".into();
                    report["width"] = size.width.into();
                    report["height"] = size.height.into();
                    svgs.push((fence.index, text));
                }
                mermaid::Entry::Failed(error) => {
                    report["state"] = "failed".into();
                    report["error"] = error.to_string().into();
                    if let mermaid::RenderError::Syntax { line: Some(line), .. } = error {
                        report["error_line"] = line.into();
                    }
                }
            }
            diagrams.push(report);
        }
        Ok((serde_json::json!({ "diagrams": diagrams }), svgs))
    }

    /// Shows `page` as the open HTML document, as if a read had made it (window tests have no daemon to read from).
    #[cfg(test)]
    pub(crate) fn show_page_for_test(&mut self, page: Box<dyn web::WebSurface>, window: &mut Window, cx: &mut Context<Self>) {
        let (project, path) = ("local/drive/a/app".to_owned(), "page.html".to_owned());
        let focus = cx.on_focus(&page.focus_handle(), window, |_, _, cx| cx.emit(DriveEvent::Focused));
        self.web = Some(WebSlot { project: project.clone(), path: path.clone(), surface: page, modified: String::new(), _opens: Task::ready(()), _page: Task::ready(()), _focus: focus });
        let doc = Document { project, path, kind: Kind::Html, title: None, front_matter: None, body_line: 1, body: String::new(), modified: String::new(), pixels: None };
        self.document = Some(Load::Ready(doc));
        cx.notify();
    }

    /// Follows the root's `window_blur`, which decides what shows where a resize uncovers the page's frame.
    pub fn set_window_blur(&mut self, blur: bool, cx: &mut Context<Self>) {
        if std::mem::replace(&mut self.window_blur, blur) != blur {
            cx.notify();
        }
    }

    /// Reads the projects, the tree and the open document again: after a reconnect, and for Retry.
    fn reload(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.file.is_some() {
            return self.read_file(window, cx);
        }
        self.connects = crate::daemon::connects();
        self.load_projects(window, cx);
        if self.project.is_some() {
            self.load_entries(window, cx);
            self.load_memories(window, cx);
        }
        if let Some(path) = self.path.clone() {
            self.read(path, window, cx);
        }
        self.fetch_comments(window, cx);
        cx.notify();
    }

    /// A `drive.changed` (or any daemon change) came in: read again what it touched.
    fn changed(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(named) = self.waiting {
            return self.changed_while_waiting(named, window, cx);
        }
        // A linked file has no Drive events: it is read again when its machine says it changed, when the daemon
        // comes back or when an earlier read failed.
        if let Some((machine, path)) = &self.file {
            if crate::daemon::file_changes(machine, path) != self.file_seen || crate::daemon::connects() != self.connects || matches!(self.document, Some(Load::Failed(_))) {
                self.read_file(window, cx);
            }
            return;
        }
        let (cursor, moves) = crate::daemon::drive_moves_since(self.moves_cursor);
        self.moves_cursor = cursor;
        let mine: Vec<Move> = moves.into_iter().filter(|(project, _)| self.project.as_ref() == Some(project)).map(|(_, mv)| mv).collect();
        if !mine.is_empty() {
            self.follow(&mine, window, cx);
        }
        // A call made while the daemon restarted was lost or failed, and no `drive.changed` repeats it.
        if crate::daemon::connects() != self.connects {
            self.reload(window, cx);
            return;
        }
        let root_moved = crate::daemon::drive_changes(None) != self.seen.0;
        let machine_left = crate::daemon::machines_left() != self.machines_left_seen;
        if root_moved || machine_left || matches!(self.projects, Load::Failed(_)) || unreachable_came_back(&self.projects, crate::daemon::machine_connected) {
            self.load_projects(window, cx);
        }
        self.comments_event(window, cx);
        self.memories_changed(window, cx);
        let Some(project) = self.project.clone() else { return };
        // A read that failed (the daemon was still starting, a machine was offline) is tried again on the next change.
        let document_failed = self.document_held || matches!(self.document, Some(Load::Failed(_)));
        let project_moved = crate::daemon::drive_changes(Some(&project)) != self.seen.1 || root_moved;
        if document_failed || matches!(self.entries, Load::Failed(_)) || project_moved {
            self.load_entries(window, cx);
            self.run_search(window, cx);
        }
        // Reading the document again also resolves its links, matches its terms and reads its comments: only a change
        // that names it, or the whole project, does that.
        if let Some(path) = self.path.clone()
            && (document_failed || crate::daemon::drive_document_changes(&project, &path) != self.document_seen)
        {
            self.read(path, window, cx);
        } else if project_moved
            && let Some(Load::Ready(doc)) = &self.document
            && doc.kind == Kind::Markdown
        {
            // A document made or moved elsewhere in the project can be what a link of the shown document names, and the
            // document's own text did not change.
            let doc = doc.clone();
            self.resolve_links(&doc, window, cx);
        }
    }

    /// A change, move or delete of the document itself can rename the pane's tab, change the path it is saved with or close it,
    /// so it is read before anyone looks. Other news waits for the first draw.
    fn changed_while_waiting(&mut self, named: u64, window: &mut Window, cx: &mut Context<Self>) {
        let (cursor, moves) = crate::daemon::drive_moves_since(self.moves_cursor);
        self.moves_cursor = cursor;
        let (Some(project), Some(open)) = (&self.project, &self.path) else { return };
        let moved = moves.iter().filter(|(of, _)| of == project).fold(open.clone(), |path, (_, mv)| rewritten(&path, mv).unwrap_or(path));
        if moved != *open || crate::daemon::drive_document_named(project, open) != named {
            self.path = Some(moved);
            self.start(window, cx);
        }
    }

    fn title(&self) -> Option<String> {
        match &self.document {
            Some(Load::Ready(doc)) => title_of(doc),
            _ => None,
        }
    }

    /// An arrow, Home, End, Page or Enter key while the tree has the keyboard: moves the cursor, folds
    /// a folder, opens a file or toggles a folder. Returns whether the key was taken.
    fn tree_key(&mut self, keystroke: &Keystroke, window: &mut Window, cx: &mut Context<Self>) -> bool {
        let owns_keys = self.tree_focus.contains_focused(window, cx) && self.menu.is_none() && self.dialog.is_none() && !self.searching() && !self.files_folded;
        if !owns_keys {
            return false;
        }
        let m = &keystroke.modifiers;
        let primary = if cfg!(target_os = "macos") { m.platform && !m.control } else { m.control && !m.platform };
        if primary && !m.alt && !m.shift && matches!(keystroke.key.as_str(), "left" | "right") {
            if keystroke.key == "left" {
                self.collapse_all(cx)
            } else {
                self.expand_all(cx)
            }
            return true;
        }
        // Cmd+Delete as in Finder on a Mac, where the key marked delete sends backspace; the Delete key elsewhere.
        let delete = if cfg!(target_os = "macos") { primary && !m.alt && !m.shift && keystroke.key == "backspace" } else { !m.modified() && keystroke.key == "delete" };
        if delete {
            self.delete_key(window, cx);
            return true;
        }
        if m.modified() {
            return false;
        }
        let (Some(key), Load::Ready(entries)) = (nav_key(&keystroke.key), &self.entries) else { return false };
        let rows = data::tree_rows(entries, &self.folded);
        let from = self.cursor.as_deref().or(self.path.as_deref());
        let at = from.and_then(|path| rows.iter().position(|e| e.path == path));
        let nav_rows: Vec<data::NavRow> = rows.iter().map(|e| data::NavRow::new(e, &self.folded)).collect();
        let nav = list_nav::step(at, key, &nav_rows, list_nav::PAGE, list_nav::Edge::Clamp);
        let paths: Vec<(String, bool)> = rows.iter().map(|e| (e.path.clone(), e.kind == Kind::Dir)).collect();
        self.by_keyboard.key();
        match nav {
            Nav::Move(at) => {
                self.cursor = Some(paths[at].0.clone());
                self.reveal_row.set(Some(at));
            }
            Nav::Fold(at, open) => {
                self.cursor = Some(paths[at].0.clone());
                if open {
                    self.folded.remove(&paths[at].0);
                } else {
                    self.folded.insert(paths[at].0.clone());
                }
            }
            Nav::Activate(at) => {
                let (path, dir) = paths[at].clone();
                self.cursor = Some(path.clone());
                if dir {
                    self.toggle(&path, cx);
                } else {
                    self.open_path(path, window, cx);
                }
            }
            Nav::Stay => {}
        }
        cx.notify();
        true
    }

    /// The Files rows and the Recent files of `entries`, kept until the listing or the folds change.
    fn tree_index(&self, entries: &[Entry]) -> TreeIndex {
        let key = (self.listing, folds_key(&self.folded));
        let mut index = self.tree_index.borrow_mut();
        if index.key != Some(key) {
            *index = TreeIndex { key: Some(key), rows: Rc::new(data::tree_row_places(entries, &self.folded)), recent: Rc::new(data::recent_places(entries, RECENT)) };
        }
        index.clone()
    }

    /// The index of the spacer above the built Files rows among the children of the scrolling tree: the Memories row,
    /// the Recent heading and its rows, the Files heading and a gap come first (see `render_tree`). The built rows
    /// follow it.
    fn rows_spacer_child(&self) -> usize {
        let memories = 1 + usize::from(self.shows_name_hint());
        memories + 1 + usize::from(!self.recent_folded) + 1 + 1
    }

    /// The Files rows to build (`ui::row_window`): those near the tree's scroll position, or near a row waiting to scroll
    /// into view, which then scrolls there. A project can hold tens of thousands of files, and building every row on
    /// each scroll frame took a second a frame (t-oz7opq7f).
    fn rows_in_view(&self, count: usize) -> row_window::InView {
        let row = f32::from(z(ROW_HEIGHT));
        let heights = vec![row; count];
        let viewport = f32::from(self.scroll.bounds().size.height);
        let viewport = if viewport > 0.0 { viewport } else { row_window::FIRST_VIEWPORT * crate::settings::zoom() };
        let spacer = self.rows_spacer_child();
        if let Some(at) = self.reveal_row.take().filter(|at| *at < count) {
            // Built around the row, so it is a child the scroll can reach; the scroll moves only as far as it must.
            let span = row_window::in_view(&heights, at as f32 * row - viewport / 2.0, viewport);
            if span.rows.contains(&at) {
                self.scroll.scroll_to_item(spacer + 1 + at - span.rows.start);
            }
            return span;
        }
        // Where the last frame laid the rows out, under the rows above them, in the scrolled content.
        let rows_top = self.scroll.bounds_for_item(spacer).map_or(0.0, |b| f32::from(b.top() - self.scroll.bounds().top()));
        row_window::in_view(&heights, -f32::from(self.scroll.offset().y) - rows_top, viewport)
    }

    /// Folds every folder. A keyboard cursor inside one moves up to its top-level folder, so it stays on a row.
    pub fn collapse_all(&mut self, cx: &mut Context<Self>) {
        let Load::Ready(entries) = &self.entries else { return };
        self.folded = data::folders(entries);
        if let Some(cursor) = &mut self.cursor
            && let Some((top, _)) = cursor.split_once('/')
        {
            *cursor = top.to_owned();
        }
        cx.notify();
    }

    /// Opens every folder, and the Files section when it is folded.
    pub fn expand_all(&mut self, cx: &mut Context<Self>) {
        self.folded.clear();
        self.files_folded = false;
        cx.notify();
    }

    /// The folders `drive.collapse_all` and `drive.expand_all` leave folded, which they answer.
    pub fn folded_count(&self) -> usize {
        self.folded.len()
    }

    /// Brings `path` (default: the open document) into the tree: the folders above it open, the tree, the Files section
    /// and a search step aside, and the tree's cursor goes to its row, scrolled into view. `alone` folds every other
    /// folder first. Fails when the tree has not loaded or does not list the path.
    pub fn locate(&mut self, path: Option<String>, alone: bool, window: &mut Window, cx: &mut Context<Self>) -> Result<String, String> {
        let path = path.filter(|p| !p.is_empty()).or_else(|| self.path.clone()).ok_or(actions::NO_OPEN_DOCUMENT)?;
        let Load::Ready(entries) = &self.entries else { return Err("the tree is still loading".to_owned()) };
        if !entries.iter().any(|e| e.path == path) {
            return Err(format!("no {path} in this project"));
        }
        let folded = data::folds_showing(entries, &self.folded, &path, alone);
        let at = data::tree_rows(entries, &folded).iter().position(|e| e.path == path);
        self.folded = folded;
        self.files_folded = false;
        self.fold_tree(Some(false), cx);
        if self.searching() {
            self.clear_search(window, cx);
        }
        if let Some(at) = at {
            self.reveal_row.set(Some(at));
        }
        self.cursor = Some(path.clone());
        cx.notify();
        Ok(path)
    }

    /// The open document's folders open and its row scrolls into view, as Zed's auto-reveal does when a file opens.
    fn reveal_open_document(&mut self) {
        let (Some(path), Load::Ready(entries)) = (self.path.as_deref(), &self.entries) else { return };
        let folded = data::folds_showing(entries, &self.folded, path, false);
        let at = data::tree_rows(entries, &folded).iter().position(|e| e.path == path);
        self.folded = folded;
        if let Some(at) = at {
            self.reveal_row.set(Some(at));
        }
    }

    /// Show in tree and Collapse to open document, from a menu or a key: the tree takes the keyboard, so the arrows go on
    /// from the row, and the row wears the keyboard mark.
    fn show_in_tree(&mut self, path: Option<String>, alone: bool, window: &mut Window, cx: &mut Context<Self>) {
        match self.locate(path, alone, window, cx) {
            Ok(_) => {
                self.by_keyboard.key();
                window.focus(&self.tree_focus, cx);
            }
            Err(e) => self.notice("Couldn't show it in the tree", &e, true, cx),
        }
    }

    /// The delete key in the tree: deletes the row under the cursor, else the open document, through the same
    /// `drive.delete` the menu runs, so a person is asked first.
    fn delete_key(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(path) = self.cursor.clone().or_else(|| self.path.clone()) else { return };
        let Some(target) = self.entry(&path).map(Target::of) else { return };
        if matches!(&target, Target::Folder(dir) if self.has_children(dir)) {
            return self.notice("Couldn't delete the folder", actions::NOT_EMPTY, true, cx);
        }
        self.run_action(Action::Delete, &target, window, cx);
    }

    /// Cmd+Alt+L (Ctrl+Alt+L off macOS) anywhere in the view: the open document in the tree.
    fn locate_key(&mut self, keystroke: &Keystroke, window: &mut Window, cx: &mut Context<Self>) -> bool {
        let m = &keystroke.modifiers;
        let primary = if cfg!(target_os = "macos") { m.platform && !m.control } else { m.control && !m.platform };
        if !(primary && m.alt && !m.shift && keystroke.key == "l") || self.path.is_none() || self.dialog.is_some() || self.file.is_some() {
            return false;
        }
        self.show_in_tree(None, false, window, cx);
        true
    }

    fn toggle(&mut self, dir: &str, cx: &mut Context<Self>) {
        if !self.folded.remove(dir) {
            self.folded.insert(dir.to_owned());
        }
        cx.notify();
    }

    #[cfg(test)]
    pub fn shown(&self) -> (Option<&str>, Option<&str>, Vec<String>) {
        let rows = match &self.entries {
            Load::Ready(entries) => data::tree_rows(entries, &self.folded).iter().map(|e| e.path.clone()).collect(),
            _ => Vec::new(),
        };
        (self.project.as_deref(), self.path.as_deref(), rows)
    }

    #[cfg(test)]
    pub fn body(&self) -> Option<&str> {
        match &self.document {
            Some(Load::Ready(doc)) if self.markdown.is_some() || self.code.is_some() => Some(&doc.body),
            _ => None,
        }
    }

    fn render_tree(&self, cx: &mut Context<Self>) -> AnyElement {
        if self.project.is_none() {
            if let Some(e) = self.shown_failure(&self.projects) {
                return ui::failed_note("drive-projects-failed", e.clone(), ui::Place::List, Some(retry_button("drive-projects-retry", cx)));
            }
            let text = if matches!(self.projects, Load::Failed(_)) { ui::load::LOADING.to_owned() } else { no_project(&self.projects) };
            return ui::empty_hint(text).into_any_element();
        }
        if self.searching() {
            return self.render_results(cx);
        }
        if let Some(id) = self.missing_project() {
            return ui::empty_hint(missing_project_text(id)).into_any_element();
        }
        // Memories is the tree's first row, not a row pinned above it: rows scrolling up under a fixed row read as its children.
        let entries = match &self.entries {
            Load::Ready(entries) => entries,
            Load::Failed(e) if self.shown_failure(&self.entries).is_some() => {
                let note = ui::failed_note("drive-tree-failed", e.clone(), ui::Place::List, Some(retry_button("drive-tree-retry", cx)));
                return self.memories_head(cx).child(note).into_any_element();
            }
            Load::Loading | Load::Failed(_) => return self.memories_head(cx).child(ui::empty_hint(ui::load::LOADING)).into_any_element(),
        };
        let files = self.files_heading(cx);
        // An empty project keeps its Files heading: it is where New folder here lives.
        if entries.is_empty() {
            return self.memories_head(cx).id("drive-tree").child(files).child(ui::empty_hint(words::empty_tree())).into_any_element();
        }
        let index = self.tree_index(entries);
        let recent = index.recent.iter().map(|&i| &entries[i]);
        let rows: &[usize] = if self.files_folded { &[] } else { &index.rows };
        let span = self.rows_in_view(rows.len());
        div()
            .id("drive-tree")
            .track_focus(&self.tree_focus)
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(|this, _, window, cx| {
                    this.by_keyboard.pointer();
                    window.focus(&this.tree_focus, cx);
                }),
            )
            .flex()
            .flex_col()
            .overflow_y_scroll()
            .track_scroll(&self.scroll)
            .child(self.memories_row(cx))
            .children(self.name_hint(cx))
            .child(section_heading(
                "drive-recent",
                "Recent",
                self.recent_folded,
                None,
                cx.listener(|this, _, _, cx| {
                    this.recent_folded = !this.recent_folded;
                    cx.notify();
                }),
            ))
            .when(!self.recent_folded, |d| d.child(div().py(z(4.0)).children(recent.map(|entry| self.render_recent(entry, cx)))))
            .child(files)
            // The rows are children of the scrolling div itself, so the cursor can scroll to one.
            .when(!self.files_folded, |d| {
                d.child(div().h(z(4.0)))
                    .child(div().flex_none().h(px(span.above)))
                    .children(rows[span.rows.clone()].iter().map(|&i| self.render_row(&entries[i], cx)))
                    .child(div().flex_none().h(px(span.below)))
                    .child(div().h(z(4.0)))
            })
            .into_any_element()
    }

    /// The Memories row and the hint under it, as a column the rest of the tree goes under.
    fn memories_head(&self, cx: &mut Context<Self>) -> Div {
        div().flex().flex_col().child(self.memories_row(cx)).children(self.name_hint(cx))
    }

    /// The Files heading is the project's root: its menu makes a folder at the top.
    fn files_heading(&self, cx: &mut Context<Self>) -> Stateful<Div> {
        let more = div().flex_none().debug_selector(|| "drive-files-slot".into()).child(self.more_button("drive-files-more", "files-heading", Target::Root, HEADING, cx)).into_any_element();
        let heading = section_heading(
            "drive-files",
            "Files",
            self.files_folded,
            Some(more),
            cx.listener(|this, _, _, cx| {
                this.files_folded = !this.files_folded;
                cx.notify();
            }),
        )
        .group(HEADING)
        .on_mouse_down(MouseButton::Right, self.context_menu(Target::Root, cx));
        match self.project.clone() {
            Some(project) => {
                let heading = self.file_drop_target(heading, String::new(), cx);
                self.drop_target(heading, project, String::new(), cx)
            }
            None => heading,
        }
    }

    /// The "..." button at the end of a row: it keeps its place, and shows while its row is hovered or its menu is open.
    fn more_button(&self, id: &'static str, anchor: &str, target: Target, group: &'static str, cx: &mut Context<Self>) -> AnyElement {
        self.more_button_id(SharedString::from(id), anchor, target, group, cx)
    }

    fn more_button_id(&self, id: SharedString, anchor: &str, target: Target, group: &'static str, cx: &mut Context<Self>) -> AnyElement {
        let open = self.menu.as_ref().is_some_and(|m| m.target == target);
        let key = SharedString::from(anchor.to_owned());
        let at = self.anchors.clone();
        let button = sidebar_icons::row_button(id, Icon::More)
            .child(self.anchors.track(key.clone()))
            .tooltip(|_, cx| cx.new(|_| ui::Tip("More actions".into())).into())
            .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
            .on_click(cx.listener(move |this, event: &ClickEvent, window, cx| {
                cx.stop_propagation();
                this.open_menu(target.clone(), at.below(&key, event.position()), window, cx);
            }));
        if open { button } else { ui::hover_only(button, group) }.into_any_element()
    }

    /// A Recent row: the file's icon, its label and how long ago it changed.
    fn render_recent(&self, entry: &Entry, cx: &mut Context<Self>) -> AnyElement {
        let path = entry.path.clone();
        let selected = self.path.as_deref() == Some(entry.path.as_str());
        let target = Target::of(entry);
        let menu_open = self.menu.as_ref().is_some_and(|m| m.target == target);
        let mono = crate::settings::get().font_family.clone();
        let more = self.more_button_id(SharedString::from(format!("drive-recent-more-{path}")), &format!("recent-{path}"), target.clone(), ROW, cx);
        // The age gives its place to the button while the row is hovered or its menu is open.
        let age = div().flex_none().font_family(mono).text_size(z(tokens::text::CAPTION)).text_color(c("dim")).child(crate::ui::time::ago(&entry.modified));
        let slot = div()
            .relative()
            .flex_none()
            .flex()
            .items_center()
            .justify_end()
            .min_w(z(sidebar_icons::ROW_BUTTON))
            .debug_selector({
                let path = path.clone();
                move || format!("drive-recent-slot-{path}")
            })
            .child(if menu_open { age.opacity(0.0) } else { ui::hidden_on_hover(age, ROW) })
            .child(div().absolute().right_0().child(more));
        let row = div()
            .id(SharedString::from(format!("drive-recent-{path}")))
            .group(ROW)
            .debug_selector({
                let path = path.clone();
                move || format!("drive-recent-{path}")
            })
            .flex()
            .items_center()
            .gap(z(8.0))
            .h(z(ROW_HEIGHT))
            .pl(z(16.0))
            .pr(z(12.0))
            .text_size(z(tokens::text::BODY))
            .text_color(c("foreground"))
            .cursor_pointer()
            .when(!selected, |d| d.hover(|s| s.bg(c("row_step"))))
            .child(file_tree::row_icon(file_tree::for_file(entry.name())))
            .child(div().flex_1().min_w_0().truncate().child(entry.label().to_owned()))
            .child(slot)
            .on_mouse_down(MouseButton::Right, self.context_menu(target, cx))
            .on_click(cx.listener(move |this, _, window, cx| this.open_path(path.clone(), window, cx)));
        if selected {
            ui::quiet_selection(row)
        } else if menu_open {
            // The hover look holds while the row's menu is open; keyboard_focus means only the keyboard's place.
            row.bg(c("row_step"))
        } else {
            row
        }
        .into_any_element()
    }

    fn render_row(&self, entry: &Entry, cx: &mut Context<Self>) -> AnyElement {
        let path = entry.path.clone();
        let selected = self.path.as_deref() == Some(entry.path.as_str());
        let dir = entry.kind == Kind::Dir;
        let open = !self.folded.contains(&entry.path);
        let icon = if dir { file_tree::for_folder(entry.name(), open) } else { file_tree::for_file(entry.name()) };
        let target = Target::of(entry);
        let menu_open = self.menu.as_ref().is_some_and(|m| m.target == target);
        let slot = div().flex_none().w(z(sidebar_icons::ROW_BUTTON)).debug_selector({
            let path = path.clone();
            move || format!("drive-row-slot-{path}")
        });
        let more = self.more_button_id(SharedString::from(format!("drive-row-more-{path}")), &format!("row-{path}"), target.clone(), ROW, cx);
        let row = ui::tree::FILES
            .row(entry.depth(), dir.then_some(open), file_tree::row_icon(icon), entry.label().to_owned())
            .id(SharedString::from(format!("drive-row-{path}")))
            .group(ROW)
            .debug_selector({
                let path = path.clone();
                move || format!("drive-row-{path}")
            })
            .cursor_pointer()
            .when(!selected, |d| d.hover(|s| s.bg(c("row_step"))))
            .when(!entry.tags.is_empty(), |row| row.child(ui::hidden_on_hover(div().flex_none().flex().items_center().children(crate::inbox_view::panel::tag_mark(&entry.tags)), ROW)))
            .child(slot.child(more))
            .on_mouse_down(MouseButton::Right, self.context_menu(target, cx))
            .on_click(cx.listener(move |this, _, window, cx| {
                if dir {
                    this.toggle(&path, cx);
                } else {
                    this.open_path(path.clone(), window, cx);
                }
            }));
        let row = self.draggable(row, entry, cx);
        if selected {
            ui::quiet_selection(row)
        } else if menu_open {
            // The hover look holds while the row's menu is open; keyboard_focus means only the keyboard's place.
            row.bg(c("row_step"))
        } else if self.by_keyboard.shows() && self.cursor.as_deref() == Some(entry.path.as_str()) {
            ui::keyboard_focus(row)
        } else {
            row
        }
        .into_any_element()
    }

    pub fn page_bar_folds_tree(&self) -> bool {
        self.page_bar_folds_tree
    }

    /// Set by the window: true only for the Drive page view that the page bar's sidebar button controls.
    /// Returns whether the flag changed.
    pub fn set_page_bar_folds_tree(&mut self, folds: bool, cx: &mut Context<Self>) -> bool {
        if self.page_bar_folds_tree == folds {
            return false;
        }
        self.page_bar_folds_tree = folds;
        cx.notify();
        true
    }

    /// The view's own tree toggle, drawn in the top bar when the page bar's button does not reach this tree.
    /// A linked file has no tree, so it gets no toggle.
    fn tree_toggle(&self, cx: &mut Context<Self>) -> Option<Stateful<Div>> {
        (!self.page_bar_folds_tree && self.file.is_none()).then(|| {
            ui::icon_button("drive-tree-toggle", Icon::Sidebar, false).debug_selector(|| "drive-tree-toggle".into()).tooltip(|_, cx| cx.new(|_| ui::Tip("Show or hide files".into())).into()).on_click(
                cx.listener(|this, _, _, cx| {
                    this.tree.toggle();
                    cx.notify();
                }),
            )
        })
    }

    pub fn tree_hidden(&self) -> bool {
        self.tree.hidden()
    }

    /// Folds or shows the tree (`None` flips it): the page bar's sidebar button reaches it through `layout.toggle`.
    pub fn fold_tree(&mut self, hidden: Option<bool>, cx: &mut Context<Self>) {
        if self.tree.fold(hidden) {
            cx.notify();
        }
    }

    /// The tree's header row: the project picker belongs to the tree, so it spans the tree's width at the search
    /// row's insets and folds away with it (t-v55jic91). It is as tall as the reader's top bar, so the two rows'
    /// lines meet at the tree's edge.
    fn picker_row(&self) -> Div {
        div()
            .flex()
            .flex_none()
            .items_center()
            .h(z(TOP_BAR_HEIGHT))
            .pl(z(16.0))
            .pr(z(12.0))
            .border_b_1()
            .border_color(c("border"))
            .child(div().debug_selector(|| "drive-picker".into()).flex_1().min_w_0().child(self.picker.clone()))
    }

    /// The view's one top row and the reader under it.
    fn render_reader(&self, cx: &mut Context<Self>) -> (Div, AnyElement) {
        if self.memories.open && self.file.is_none() {
            return (self.memories_top_bar(self.tree_toggle(cx), cx), self.render_memories(cx));
        }
        let doc = match &self.document {
            Some(Load::Ready(doc)) => doc,
            other => {
                let body = match other {
                    Some(load @ Load::Failed(e)) if self.shown_failure(load).is_some() => {
                        ui::failed_note("drive-reader-failed", e.clone(), ui::Place::Pane, Some(retry_button("drive-reader-retry", cx)))
                    }
                    Some(Load::Loading | Load::Failed(_)) => ui::empty_state(ui::load::LOADING, None).into_any_element(),
                    _ => ui::empty_state("No document open", Some("Pick one in the tree to read it here.".into())).into_any_element(),
                };
                return (top_bar(self.tree_toggle(cx), None, None, None, None), body);
            }
        };
        let target = Target::Document(doc.path.clone());
        let menu_open = self.menu.as_ref().is_some_and(|m| m.target == target);
        let more = ui::icon_button("drive-more-actions", Icon::More, menu_open)
            .debug_selector(|| "drive-more-actions".into())
            .relative()
            .child(self.anchors.track("reader-more"))
            .tooltip(|_, cx| cx.new(|_| ui::Tip("More actions".into())).into())
            .on_click(cx.listener(move |this, event: &ClickEvent, window, cx| {
                let at = this.anchors.below("reader-more", event.position());
                this.open_top_bar_menu(target.clone(), at, window, cx);
            }));
        let body = match (&doc.kind, &self.markdown) {
            (Kind::Html, _) => match &self.web {
                Some(web) => {
                    web.surface.sync_look(&web::Look { dark: crate::settings::get().dark, background: c("background"), zoom: crate::settings::zoom(), blurred: self.window_blur }, cx);
                    // A page under the pointer swallows its mouse moves, which a GPUI drag (a tree row, a mod's
                    // panel) and the tree's own resize need to follow it across the pane.
                    self.sync_page_marks();
                    let bounds = self.web_bounds.clone();
                    div()
                        .relative()
                        .size_full()
                        .child(web.surface.element(cx.has_active_drag() || self.tree.resizing() || self.comments.width.resizing()))
                        .child(canvas(move |b, _, _| bounds.set(Some(b)), |_, _, _, _| {}).absolute().inset_0())
                        .into_any_element()
                }
                None => html_source(doc, self.code.as_ref().map(|(_, state)| state), cx),
            },
            (Kind::Image, _) => self.render_picture(doc, cx),
            (Kind::Other, _) => match (self.shown_table(doc, cx), &self.table_text, &self.code) {
                (Some(table), None, _) => table.into_any_element(),
                (Some(_), Some((_, size)), code) => table_text(*size, code.as_ref().map(|(_, state)| state), cx),
                (None, _, Some((_, state))) => code::code_view(state, cx).into_any_element(),
                (None, _, None) => div().into_any_element(),
            },
            (Kind::Markdown, Some(state)) => {
                let this = cx.weak_entity();
                let full_screen: mermaid::card::OpenFullScreen = Arc::new(move |index, source, cx| {
                    this.update(cx, |_, cx| cx.emit(DriveEvent::ShowDiagram { index, source })).ok();
                });
                let images = images::resolver(self.backend.clone(), doc.project.clone(), doc.path.clone(), doc.modified.clone());
                let this = cx.weak_entity();
                let on_select: reader::OnSelect = Rc::new(move |selection, _, cx| {
                    this.update(cx, |this, cx| this.reader_selected(selection, cx)).ok();
                });
                reader::column(
                    state,
                    self.pane_width.clone(),
                    reader::Options {
                        column: self.column_width.clone(),
                        full_screen: Some(full_screen),
                        images: Some(images),
                        on_select: Some(on_select),
                        links: Some(self.link_wiring(cx)),
                        terms: Some(self.listed_terms.clone()),
                    },
                    cx,
                )
                .into_any_element()
            }
            _ => div().into_any_element(),
        };
        // A linked file is not a Drive document: no tree to show and none of Drive's actions.
        let (more, shown) = match &self.file {
            Some((machine, path)) => (None, Some(if machine == crate::daemon::LOCAL_MACHINE { path.clone() } else { format!("{machine}:{path}") })),
            None => (Some(more), None),
        };
        // A linked file is no Drive document either, so it takes no comments.
        let threads = self.threads().cloned();
        let controls = match &threads {
            Some(threads) => (doc.kind == Kind::Markdown).then(|| threads.update(cx, |threads, cx| threads.controls(cx))),
            None => self.file.is_none().then(|| self.render_comment_controls(doc, cx)),
        };
        let controls = match self.shown_table(doc, cx) {
            Some(table) => Some(div().flex().flex_none().items_center().gap(z(12.0)).child(self.table_controls(&table, cx)).children(controls).into_any_element()),
            None => controls,
        };
        let controls = match (doc.kind, doc.pixels) {
            (Kind::Image, Some(pixels)) => Some(div().flex().flex_none().items_center().gap(z(12.0)).child(self.render_zoom_controls(pixels, cx)).children(controls).into_any_element()),
            _ => controls,
        };
        let page = self.shows_page();
        if let Some(threads) = threads {
            let commentable = doc.kind == Kind::Markdown;
            let reading = threads.update(cx, |threads, cx| {
                let overlay = commentable.then(|| threads.overlay(cx)).flatten();
                threads.beside(div().debug_selector(|| "drive-reader".into()).flex_1().min_w_0().h_full().child(body).children(overlay), commentable, cx)
            });
            let reading = div().flex().size_full().child(reading);
            return (top_bar(self.tree_toggle(cx), Some(doc), shown.as_deref(), controls, more), reading.into_any_element());
        }
        let commentable = self.file.is_none() && (matches!(doc.kind, Kind::Markdown | Kind::Image) || page);
        let column = (commentable && self.comments_visible()).then(|| self.render_comments_column(&doc.body, cx));
        let selects = self.file.is_none() && (doc.kind == Kind::Markdown || page);
        let pick = selects.then(|| self.render_pick(cx)).flatten();
        let composer = commentable.then(|| self.render_floating_composer(cx)).flatten();
        let reading = div().flex().size_full().child(div().debug_selector(|| "drive-reader".into()).flex_1().min_w_0().h_full().child(body).children(pick).children(composer)).children(column);
        (top_bar(self.tree_toggle(cx), Some(doc), shown.as_deref(), controls, more), reading.into_any_element())
    }
}

/// The reader's header row, right of the tree's edge: the document's name, folder and age, and
/// at the end the comment controls and its More actions button while a document is open. It stays put.
/// `shown` replaces the document's project path: a linked file shows its machine and absolute path.
fn top_bar(toggle: Option<Stateful<Div>>, doc: Option<&Document>, shown: Option<&str>, comments: Option<AnyElement>, more: Option<Stateful<Div>>) -> Div {
    let path = shown.unwrap_or_else(|| doc.map_or("", |d| d.path.as_str()));
    let (folder, name) = path.rsplit_once('/').unwrap_or(("", path));
    let mono = crate::settings::get().font_family.clone();
    let age = doc.map(|d| crate::ui::time::ago(&d.modified)).unwrap_or_default();
    let quiet = |text: String| div().flex_none().font_family(mono.clone()).text_size(z(tokens::text::DETAIL)).text_color(c("dim")).child(text);
    div()
        .flex()
        .flex_none()
        .items_center()
        .gap(z(8.0))
        .h(z(TOP_BAR_HEIGHT))
        .pl(z(10.0))
        .pr(z(20.0))
        .border_b_1()
        .border_color(c("border"))
        .children(toggle)
        .child(div().min_w_0().truncate().text_size(z(tokens::text::FIELD)).font_weight(FontWeight::SEMIBOLD).child(name.to_owned()))
        .when(!folder.is_empty(), |d| d.child(quiet(folder.to_owned())))
        .when(!folder.is_empty() && !age.is_empty(), |d| d.child(quiet("·".to_owned())))
        .when(!age.is_empty(), |d| d.child(quiet(age)))
        .child(div().flex_1())
        .children(comments)
        .children(more)
}

fn file_error_text(error: data::FileError) -> String {
    match error {
        data::FileError::NotFound(m) | data::FileError::Invalid(m) | data::FileError::Unavailable(m) => m,
    }
}

/// The title a document goes by: its own, else its file name.
fn title_of(doc: &Document) -> Option<String> {
    doc.title.clone().or_else(|| doc.path.rsplit('/').next().map(str::to_owned))
}

/// The reader's header block for a Markdown document: the title unless the body's first heading says it.
fn header(doc: &Document) -> reader::Header {
    reader::Header {
        title: title_of(doc).filter(|t| !starts_with_heading(&doc.body, t)),
        updated: Some(crate::ui::time::local_date_time(&doc.modified)).filter(|t| !t.is_empty()),
        rows: reader::front_matter_rows(doc.front_matter.as_ref()),
    }
}

/// A table's raw text: its first page in the code view, under a note when the file is larger than the page.
fn table_text(size: u64, code: Option<&Entity<gpui_base::input::EditorState>>, cx: &mut App) -> AnyElement {
    let note = (size > TEXT_PAGE).then(|| {
        div().flex().flex_none().items_center().h(z(NOTE_ROW_HEIGHT)).px(z(16.0)).border_b_1().border_color(c("border")).text_size(z(tokens::text::DETAIL)).text_color(c("dim")).child(format!(
            "Showing the first {} of {}. The table shows every row.",
            bytes_text(TEXT_PAGE),
            bytes_text(size)
        ))
    });
    let source = match code {
        Some(state) => code::code_view(state, cx).into_any_element(),
        None => ui::empty_state(ui::load::LOADING, None).into_any_element(),
    };
    div().flex().flex_col().size_full().children(note).child(div().flex_1().min_h_0().child(source)).into_any_element()
}

/// A size in bytes as people read it: 2 MB, 609 MB, 1.2 GB.
fn bytes_text(n: u64) -> String {
    const MB: f64 = 1024.0 * 1024.0;
    match n as f64 {
        b if b >= MB * 1024.0 => format!("{:.1} GB", b / MB / 1024.0),
        b if b >= MB => format!("{:.0} MB", b / MB),
        b => format!("{:.0} KB", (b / 1024.0).max(1.0)),
    }
}

/// An HTML document's source under a one-line note, where the page cannot render here: the note
/// offers the system browser instead.
fn html_source(doc: &Document, code: Option<&Entity<gpui_base::input::EditorState>>, cx: &mut App) -> AnyElement {
    let copy = doc.clone();
    let open = div().id("drive-open-in-browser").flex_none().text_color(c("accent_text")).cursor_pointer().hover(|s| s.underline()).child("Open in browser").on_click(move |_, _, _| {
        if let Err(e) = browser::open(&copy, &std::env::temp_dir().join("ktrlr-drive")) {
            tracing::warn!("cannot open {} in the browser: {e}", copy.path);
        }
    });
    let note = div()
        .flex()
        .flex_none()
        .items_center()
        .gap(z(12.0))
        .h(z(NOTE_ROW_HEIGHT))
        .px(z(16.0))
        .border_b_1()
        .border_color(c("border"))
        .text_size(z(tokens::text::BODY))
        .text_color(c("dim"))
        .child(div().flex_1().min_w_0().truncate().child("This ktrlr shows HTML as source. The browser runs it without the sandbox."))
        .child(open);
    let source = match code {
        Some(state) => code::code_view(state, cx).into_any_element(),
        None => div().into_any_element(),
    };
    div().flex().flex_col().size_full().child(note).child(div().flex_1().min_h_0().child(source)).into_any_element()
}

/// A tree section's header band, as the sidebar's (`ui::section_header`). `more` is a button that sits
/// before the chevron and keeps its place when it is faded.
fn section_heading(id: &'static str, title: &'static str, folded: bool, more: Option<AnyElement>, on_click: impl Fn(&ClickEvent, &mut Window, &mut App) + 'static) -> Stateful<Div> {
    ui::section_header(id, title, more.into_iter().collect(), None, folded).debug_selector(move || id.into()).cursor_pointer().on_click(on_click)
}

/// Whether the body opens with `title` as its first heading, which then names the document on its own.
pub fn starts_with_heading(body: &str, title: &str) -> bool {
    body.lines().find(|l| !l.trim().is_empty()).and_then(|l| l.strip_prefix("# ")).is_some_and(|h| h.trim() == title.trim())
}

/// `name` inside folder `dir` (empty: the project's top).
fn child_path(dir: &str, name: &str) -> String {
    if dir.is_empty() { name.to_owned() } else { format!("{dir}/{name}") }
}

/// `name` in the folder `path` is in.
fn sibling_path(path: &str, name: &str) -> String {
    child_path(path.rsplit_once('/').map_or("", |(folder, _)| folder), name)
}

/// Why a machine takes no writes: its link is not up. `None` for this computer and for a connected machine.
fn offline_text(machine: &str, link: Option<&Value>) -> Option<String> {
    if machine == crate::daemon::LOCAL_MACHINE || link.is_some_and(|m| m["link"] == "connected") {
        return None;
    }
    let state = link.and_then(|m| m["link"].as_str()).filter(|l| !l.is_empty()).map_or("offline".to_owned(), |l| l.replace('_', " "));
    Some(match link.and_then(|m| m["error"].as_str()).filter(|e| !e.is_empty()) {
        Some(error) => format!("{machine} is {state}: {error}"),
        None => format!("{machine} is {state}"),
    })
}

/// `path` under `mv`: the move's `to` when `path` is the moved item, and `to` plus the rest when it is inside it.
fn rewritten(path: &str, mv: &Move) -> Option<String> {
    if path == mv.from {
        return Some(mv.to.clone());
    }
    let rest = path.strip_prefix(mv.from.as_str())?;
    rest.starts_with('/').then(|| format!("{}{rest}", mv.to))
}

/// What the tree says before a project shows: an empty Drive says so instead of loading forever.
fn missing_project_text(id: &str) -> String {
    format!("No Drive project {id}. Pick one above.")
}

fn no_project(projects: &Load<Projects>) -> String {
    match projects {
        Load::Loading => ui::load::LOADING.to_owned(),
        Load::Ready(p) if p.projects.is_empty() => words::none_yet_explained(),
        _ => words::pick_placeholder(),
    }
}

/// The projects the picker lists: those on the window's machine scope, in the picker's order.
/// Copy path's text for `rel` in `project` (`<machine>/drive/<project>`), from a `drive.projects` list: for a caller with no
/// Drive view to ask, as the sidebar's Drive section.
pub fn project_path_text(projects: &[data::Project], project: &str, rel: &str) -> Result<String, String> {
    let found = projects.iter().find(|p| p.id == project).ok_or_else(|| format!("Drive has no project {project}"))?;
    let root = found.root.as_deref().ok_or(actions::NO_ROOT)?;
    Ok(actions::path_text(&found.machine, found.machine == crate::daemon::LOCAL_MACHINE, root, rel))
}

fn in_scope(projects: &[data::Project]) -> Vec<&data::Project> {
    let scope = crate::machine_scope::get();
    data::grouped(projects).into_iter().filter(|p| scope.shows(Some(&p.machine))).collect()
}

/// What the tree's error strip says on hover, one line a machine. The project list is a snapshot: a machine whose link
/// came back since then has none.
fn banners(projects: &Load<Projects>, connected: impl Fn(&str) -> bool) -> Vec<String> {
    match projects {
        Load::Ready(p) => p.unreachable.iter().filter(|(m, _)| !connected(m) && crate::machine_scope::get().shows(Some(m))).map(|(m, e)| ui::connection_strip::line(m, e)).collect(),
        Load::Failed(e) => vec![e.to_string()],
        Load::Loading => Vec::new(),
    }
}

/// A machine the project list said was unreachable has its link up again, so the list is out of date.
fn unreachable_came_back(projects: &Load<Projects>, connected: impl Fn(&str) -> bool) -> bool {
    matches!(projects, Load::Ready(p) if p.unreachable.iter().any(|(machine, _)| connected(machine)))
}

/// A Retry that reads everything again, under a failed load's note.
fn retry_button(id: &'static str, cx: &mut Context<DriveView>) -> AnyElement {
    div()
        .id(id)
        .debug_selector(move || id.into())
        .px(z(10.0))
        .py(z(4.0))
        .rounded(z(tokens::radius::MD))
        .border_1()
        .border_color(c("border"))
        .text_size(z(tokens::text::BODY))
        .text_color(c("foreground"))
        .cursor_pointer()
        .hover(|s| s.bg(c("hover")))
        .child("Retry")
        .on_click(cx.listener(|this, _, window, cx| this.reload(window, cx)))
        .into_any_element()
}

impl Render for DriveView {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let _view = crate::bench::view("drive", cx);
        self.start(window, cx);
        self.follow_scope(window, cx);
        self.repaint_marks_in_theme(cx);
        let side = self
            .tree
            .panel("drive-tree-edge", |v: &mut Self| &mut v.tree, cx)
            .flex()
            .flex_col()
            .child(self.picker_row())
            .child(self.render_search_field(cx))
            .child(div().flex().flex_col().flex_1().min_h_0().bg(c("section_body")).child(self.render_tree(cx)))
            .children(ui::connection_strip::strip("drive-machine-errors", banners(&self.projects, crate::daemon::machine_connected)));
        let (top, reader) = self.render_reader(cx);
        let menu = self.render_menu(cx);
        div()
            .id("drive-view")
            .track_focus(&self.focus)
            .relative()
            .flex()
            .flex_col()
            .size_full()
            .bg(c("background"))
            .text_color(c("foreground"))
            // A click anywhere in the view gives it the keyboard, which F2 and Esc need; a field the click focused keeps it.
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(|this, _, window, cx| {
                    if !this.focus.contains_focused(window, cx) {
                        window.focus(&this.focus, cx);
                    }
                }),
            )
            .on_key_down(cx.listener(|this, event: &KeyDownEvent, window, cx| {
                if this.picture_key(&event.keystroke, window, cx)
                    || this.menu_key(&event.keystroke, window, cx)
                    || this.tree_key(&event.keystroke, window, cx)
                    || (this.menu.is_none() && this.locate_key(&event.keystroke, window, cx))
                    || (this.menu.is_none() && this.memories_key(&event.keystroke, window, cx))
                {
                    cx.stop_propagation();
                }
            }))
            .on_key_up(cx.listener(|this, event: &KeyUpEvent, _, cx| this.picture_key_up(&event.keystroke, cx)))
            // The window binds F2 to tab.rename, and a key binding is dispatched before any key listener, so a key
            // handler here would never run. The action reaches this view first because the focus is inside it.
            .on_action(cx.listener(|this, action: &ShellAction, window, cx| {
                // An image on the clipboard becomes a file of the shown folder. Text goes on to the field that has the
                // keyboard, which takes its own paste before this.
                if action.id() == "terminal.paste" && this.dialog.is_none() && (this.paste_files(window, cx) || this.paste_image(window, cx)) {
                    return;
                }
                if this.dialog.is_none() && this.picture_zoom_action(action.id(), cx) {
                    return;
                }
                if action.id() != "tab.rename" || (this.path.is_none() && this.dialog.is_none()) {
                    return cx.propagate();
                }
                if let (None, Some(path)) = (&this.dialog, this.path.clone()) {
                    this.open_rename(path, window, cx);
                }
            }))
            // The tree runs the view's full height, header row and all, so its edge splits the header too.
            .child(
                div()
                    .flex()
                    .flex_1()
                    .min_h_0()
                    .when(!self.tree.hidden() && self.file.is_none(), |d| d.child(side))
                    .child(div().flex().flex_col().flex_1().min_w_0().h_full().child(top).child(div().flex_1().min_h_0().child(reader))),
            )
            .when(self.tree.resizing(), |d| d.child(SideWidth::drag_listener(|v: &mut Self| &mut v.tree, cx)))
            .when(self.comments.width.resizing(), |d| d.child(SideWidth::drag_listener(|v: &mut Self| &mut v.comments.width, cx)))
            .when(self.memories.width.resizing(), |d| d.child(SideWidth::drag_listener(|v: &mut Self| &mut v.memories.width, cx)))
            .children(menu)
    }
}

#[cfg(test)]
mod tests {
    use std::sync::Mutex;

    use std::rc::Rc;

    use serde_json::json;

    use super::data::{Document, FileBytes, FileError, Moved, Project, ReadError, WriteError};
    use super::web::testing;
    use super::web::{WebEvents, WebSurface};
    use super::{Arc, Backend, DriveView, Entry, Kind, Projects};

    /// Every `Fake::file` call, from every test: a test looks only for its own paths.
    static FILES_ASKED: Mutex<Vec<(String, String)>> = Mutex::new(Vec::new());

    struct Fake {
        entries: Mutex<Vec<Entry>>,
        body: Mutex<String>,
        modified: Mutex<String>,
    }

    impl Backend for Fake {
        fn projects(&self) -> Result<Projects, String> {
            let project = |id: &str, machine: &str| Project {
                id: id.into(),
                machine: machine.into(),
                kind: if id.ends_with("/shared") { super::data::ProjectKind::Shared } else { super::data::ProjectKind::Repo },
                name: id.rsplit("/drive/").next().unwrap().into(),
                documents: 2,
                root: None,
            };
            Ok(Projects { projects: vec![project("box/drive/shared", "box"), project("local/drive/hay-kot/ktrlr", "local")], unreachable: vec![] })
        }

        fn list(&self, project: &str) -> Result<Vec<Entry>, String> {
            if project.starts_with("box/") {
                return Ok(vec![]);
            }
            Ok(self.entries.lock().unwrap().clone())
        }

        fn read(&self, project: &str, path: &str) -> Result<Document, ReadError> {
            let kind = if path.ends_with(".md") {
                Kind::Markdown
            } else if path.ends_with(".html") {
                Kind::Html
            } else {
                Kind::Other
            };
            Ok(Document {
                project: project.into(),
                path: path.into(),
                kind,
                title: Some("Runs".into()),
                front_matter: None,
                body_line: 1,
                body: self.body.lock().unwrap().clone(),
                modified: self.modified.lock().unwrap().clone(),
                pixels: None,
            })
        }

        fn file(&self, project: &str, path: &str) -> Result<FileBytes, FileError> {
            FILES_ASKED.lock().unwrap().push((project.into(), path.into()));
            Err(FileError::NotFound(path.into()))
        }

        fn read_file(&self, machine: &str, path: &str) -> Result<Document, ReadError> {
            let reply = json!({ "machine": machine, "path": path, "kind": if path.ends_with(".md") { "markdown" } else { "other" }, "body": self.body.lock().unwrap().clone(), "modified": "" });
            Ok(Document::from_file_json(&reply))
        }

        fn mkdir(&self, _: &str, _: &str) -> Result<Vec<String>, WriteError> {
            unreachable!("no test writes through Fake")
        }

        fn move_to(&self, _: &str, _: &str, _: &str, _: bool) -> Result<Moved, WriteError> {
            unreachable!("no test writes through Fake")
        }

        fn delete(&self, _: &str, _: &str) -> Result<(), WriteError> {
            unreachable!("no test writes through Fake")
        }

        fn memories(&self, query: &super::memory_data::MemoryQuery) -> Result<super::memory_data::MemoryList, String> {
            MEMORY_LISTS.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
            let row = |id: &str, machine: &str, title: &str| json!({ "id": id, "machine": machine, "scope": query.scope, "title": title, "kind": "lesson", "author_kind": "agent", "user": "sam", "score": 1, "updated_at": "2026-12-05T12:00:00Z" });
            let reply = json!({
                "memories": [row("mem-build", "local", "Build through just"), row("box/mem-ports", "box", "Port 8080 is taken on box")],
                "machines": [{ "name": "local", "state": "connected" }, { "name": "box", "state": "offline", "stale": true, "as_of": "2026-12-05T12:00:00Z", "error": "ssh: timed out" }],
            });
            Ok(super::memory_data::MemoryList::from_json(&reply))
        }

        fn memory(&self, id: &str) -> Result<super::memory_data::MemoryDetail, String> {
            let reply = json!({ "memory": { "id": id, "machine": "local", "scope": "repo/hay-kot/ktrlr", "title": "Build through just", "body": "Run cargo through `just`.", "kind": "lesson", "status": "active", "author": { "kind": "agent", "agent": "claude", "user": "sam" }, "score": 1, "updated_at": "2026-12-05T12:00:00Z" } });
            Ok(super::memory_data::MemoryDetail::from_json(&reply).unwrap())
        }
    }

    /// Every `Fake::memories` call, from every test.
    static MEMORY_LISTS: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);

    /// One project with one document, under an id no other test counts changes for, that counts its reads.
    struct OneDocument {
        reads: std::sync::atomic::AtomicUsize,
    }

    const ONE_DOCUMENT: &str = "local/drive/one-document";

    impl Backend for OneDocument {
        fn projects(&self) -> Result<Projects, String> {
            let project = Project { id: ONE_DOCUMENT.into(), machine: "local".into(), kind: super::data::ProjectKind::Repo, name: "one-document".into(), documents: 2, root: None };
            Ok(Projects { projects: vec![project], unreachable: vec![] })
        }

        fn list(&self, _: &str) -> Result<Vec<Entry>, String> {
            Ok(vec![entry("plan.md", Kind::Markdown), entry("other.md", Kind::Markdown)])
        }

        fn read(&self, project: &str, path: &str) -> Result<Document, ReadError> {
            self.reads.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
            Ok(Document {
                project: project.into(),
                path: path.into(),
                kind: Kind::Markdown,
                title: None,
                front_matter: None,
                body_line: 1,
                body: "# Plan\n".into(),
                modified: String::new(),
                pixels: None,
            })
        }

        fn file(&self, _: &str, path: &str) -> Result<FileBytes, FileError> {
            Err(FileError::NotFound(path.into()))
        }

        fn mkdir(&self, _: &str, _: &str) -> Result<Vec<String>, WriteError> {
            unreachable!()
        }

        fn move_to(&self, _: &str, _: &str, _: &str, _: bool) -> Result<Moved, WriteError> {
            unreachable!()
        }

        fn delete(&self, _: &str, _: &str) -> Result<(), WriteError> {
            unreachable!()
        }
    }

    #[gpui::test]
    fn the_shown_document_is_read_again_only_when_a_change_names_it(cx: &mut gpui::TestAppContext) {
        cx.update(ktrlr_shell::init);
        let fake = Arc::new(OneDocument { reads: Default::default() });
        let backend: Arc<dyn Backend> = fake.clone();
        let (view, cx) = cx.add_window_view(|window, cx| DriveView::new(backend, &json!({}), window, cx));
        cx.run_until_parked();
        view.update_in(cx, |v, window, cx| v.read("plan.md".into(), window, cx));
        cx.run_until_parked();
        let reads = || fake.reads.load(std::sync::atomic::Ordering::SeqCst);
        let read_once = reads();
        let change = |project: Option<&str>, paths: &[&str], cx: &mut gpui::VisualTestContext| {
            crate::daemon::count_drive_paths_change_for_test(project, paths);
            view.update_in(cx, |v, window, cx| v.changed(window, cx));
            cx.run_until_parked();
        };

        change(Some(ONE_DOCUMENT), &["other.md"], cx);
        assert_eq!(reads(), read_once, "another document of the project changed");
        change(None, &["*"], cx);
        assert_eq!(reads(), read_once, "something under the Drive root changed");
        change(Some(ONE_DOCUMENT), &["plan.md"], cx);
        assert_eq!(reads(), read_once + 1, "the shown document changed");
        change(Some(ONE_DOCUMENT), &[], cx);
        assert_eq!(reads(), read_once + 2, "an event that names no paths counts for the whole project");
    }

    /// A project whose shown document links to `[[later]]`, which exists once `later_exists` is set. It counts its reads and resolves.
    struct LinkedDocument {
        reads: std::sync::atomic::AtomicUsize,
        resolves: std::sync::atomic::AtomicUsize,
        later_exists: std::sync::atomic::AtomicBool,
    }

    const LINKED_DOCUMENT: &str = "local/drive/linked-document";

    impl Backend for LinkedDocument {
        fn projects(&self) -> Result<Projects, String> {
            let project = Project { id: LINKED_DOCUMENT.into(), machine: "local".into(), kind: super::data::ProjectKind::Repo, name: "linked-document".into(), documents: 1, root: None };
            Ok(Projects { projects: vec![project], unreachable: vec![] })
        }

        fn list(&self, _: &str) -> Result<Vec<Entry>, String> {
            Ok(vec![entry("plan.md", Kind::Markdown)])
        }

        fn read(&self, project: &str, path: &str) -> Result<Document, ReadError> {
            self.reads.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
            Ok(Document {
                project: project.into(),
                path: path.into(),
                kind: Kind::Markdown,
                title: None,
                front_matter: None,
                body_line: 1,
                body: "See [[later]]\n".into(),
                modified: String::new(),
                pixels: None,
            })
        }

        fn resolve(&self, project: &str, _: &str, names: &[String], paths: &[String]) -> Result<super::data::Resolved, ReadError> {
            self.resolves.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
            let found = self.later_exists.load(std::sync::atomic::Ordering::SeqCst);
            let target = |name: &String| (name.clone(), (found && name == "later").then(|| crate::markdown::doc_links::Target { project: project.to_owned(), path: "later.md".into() }));
            Ok(super::data::Resolved { names: names.iter().map(target).collect(), paths: paths.iter().map(target).collect() })
        }

        fn terms(&self, _: &str, _: &str) -> Result<Vec<super::data::Term>, ReadError> {
            Ok(Vec::new())
        }

        fn file(&self, _: &str, path: &str) -> Result<FileBytes, FileError> {
            Err(FileError::NotFound(path.into()))
        }

        fn mkdir(&self, _: &str, _: &str) -> Result<Vec<String>, WriteError> {
            unreachable!()
        }

        fn move_to(&self, _: &str, _: &str, _: &str, _: bool) -> Result<Moved, WriteError> {
            unreachable!()
        }

        fn delete(&self, _: &str, _: &str) -> Result<(), WriteError> {
            unreachable!()
        }
    }

    #[gpui::test]
    fn a_link_to_a_document_made_later_resolves_after_a_project_change_without_a_new_read(cx: &mut gpui::TestAppContext) {
        use std::sync::atomic::Ordering::SeqCst;
        cx.update(ktrlr_shell::init);
        let fake = Arc::new(LinkedDocument { reads: Default::default(), resolves: Default::default(), later_exists: Default::default() });
        let backend: Arc<dyn Backend> = fake.clone();
        let (view, cx) = cx.add_window_view(|window, cx| DriveView::new(backend, &json!({}), window, cx));
        cx.run_until_parked();
        view.update_in(cx, |v, window, cx| v.read("plan.md".into(), window, cx));
        cx.run_until_parked();
        let shown = |cx: &mut gpui::VisualTestContext| view.read_with(cx, |v, _| v.links.get(&crate::markdown::doc_links::wiki_url("later")));
        assert_eq!(shown(cx), Some(None), "the link points nowhere yet");
        let changed = |cx: &mut gpui::VisualTestContext| {
            view.update_in(cx, |v, window, cx| v.changed(window, cx));
            cx.run_until_parked();
        };
        let (reads, resolves) = (fake.reads.load(SeqCst), fake.resolves.load(SeqCst));

        fake.later_exists.store(true, SeqCst);
        crate::daemon::count_drive_paths_change_for_test(Some(LINKED_DOCUMENT), &["later.md"]);
        changed(cx);
        assert_eq!(fake.reads.load(SeqCst), reads, "the shown document did not change");
        assert_eq!(fake.resolves.load(SeqCst), resolves + 1, "its links are asked again");
        assert_eq!(shown(cx).flatten().map(|t| t.path), Some("later.md".to_owned()));

        crate::daemon::count_drive_paths_change_for_test(Some(LINKED_DOCUMENT), &["plan.md"]);
        changed(cx);
        assert_eq!(fake.reads.load(SeqCst), reads + 1, "a change that names the document reads it");
        assert_eq!(fake.resolves.load(SeqCst), resolves + 2, "and the read resolves once, not twice");
    }

    #[gpui::test]
    fn the_memories_row_opens_the_projects_memories_and_a_document_takes_the_reader_back(cx: &mut gpui::TestAppContext) {
        cx.update(ktrlr_shell::init);
        let fake = Arc::new(Fake { entries: Mutex::new(vec![entry("plans/runs.md", Kind::Markdown)]), body: Mutex::new("# Runs\n".into()), modified: Mutex::new("2026-12-05T12:00:00Z".into()) });
        let backend: Arc<dyn Backend> = fake.clone();
        let (view, cx) = cx.add_window_view(|window, cx| DriveView::new(backend, &json!({}), window, cx));
        cx.run_until_parked();
        cx.update(|window, cx| window.draw(cx).clear(cx));
        let row = cx.debug_bounds("drive-memories").expect("the Memories row tops the tree");
        let recent = cx.debug_bounds("drive-recent").expect("the tree shows");
        assert!(row.bottom() <= recent.top());

        cx.simulate_click(row.center(), gpui::Modifiers::none());
        cx.run_until_parked();
        view.update(cx, |v, _| {
            assert!(v.memories_open());
            assert_eq!(v.listed_memories(), ["mem-build", "box/mem-ports"], "a repository's memories from every machine");
        });
        cx.update(|window, cx| window.draw(cx).clear(cx));
        assert!(cx.debug_bounds("drive-memories-page").is_some(), "the page takes the reader's place");
        let strip = cx.debug_bounds("drive-memories-machine-errors").expect("the machine that did not answer is in the strip");
        let list = cx.debug_bounds("drive-memories-list").expect("the list shows");
        assert!(strip.top() >= list.bottom(), "the strip is under the list");

        let first = cx.debug_bounds("drive-memory-mem-build").expect("a row per memory");
        cx.simulate_click(first.center(), gpui::Modifiers::none());
        cx.run_until_parked();
        view.update(cx, |v, _| assert_eq!(v.selected_memory(), Some("mem-build")));
        cx.update(|window, cx| window.draw(cx).clear(cx));
        assert!(cx.debug_bounds("drive-memory-detail").is_some());

        cx.simulate_keystrokes("down");
        cx.run_until_parked();
        view.update(cx, |v, _| assert_eq!(v.selected_memory(), Some("box/mem-ports"), "Down moves the selection"));

        view.update_in(cx, |v, window, cx| v.open_path("plans/runs.md".into(), window, cx));
        cx.run_until_parked();
        view.update(cx, |v, _| {
            assert!(!v.memories_open(), "a document takes the reader back");
            assert_eq!(v.body(), Some("# Runs\n"));
        });
    }

    /// The personal project of t-mnhmjz2t: its own memories from every machine, and while daemon.json names no user a line
    /// that opens the welcome to set it.
    struct PersonalFake {
        configured: bool,
        asked: Mutex<Vec<super::memory_data::MemoryQuery>>,
    }

    impl Backend for PersonalFake {
        fn projects(&self) -> Result<Projects, String> {
            let personal = |machine: &str| Project {
                id: format!("{machine}/drive/personal"),
                machine: machine.into(),
                kind: super::data::ProjectKind::Personal,
                name: "personal".into(),
                documents: 0,
                root: None,
            };
            Ok(Projects { projects: vec![personal("local"), personal("box")], unreachable: vec![] })
        }
        fn list(&self, _: &str) -> Result<Vec<Entry>, String> {
            Ok(vec![])
        }
        fn read(&self, _: &str, path: &str) -> Result<Document, ReadError> {
            Err(ReadError::Other(format!("no {path}")))
        }
        fn file(&self, _: &str, path: &str) -> Result<FileBytes, FileError> {
            Err(FileError::NotFound(path.into()))
        }
        fn mkdir(&self, _: &str, _: &str) -> Result<Vec<String>, WriteError> {
            unreachable!("no test writes through PersonalFake")
        }
        fn move_to(&self, _: &str, _: &str, _: &str, _: bool) -> Result<Moved, WriteError> {
            unreachable!("no test writes through PersonalFake")
        }
        fn delete(&self, _: &str, _: &str) -> Result<(), WriteError> {
            unreachable!("no test writes through PersonalFake")
        }
        fn memories(&self, query: &super::memory_data::MemoryQuery) -> Result<super::memory_data::MemoryList, String> {
            self.asked.lock().unwrap().push(query.clone());
            let row = |id: &str, machine: &str, scope: &str| json!({ "id": id, "machine": machine, "scope": scope, "title": id, "kind": "lesson", "author_kind": "human", "user": "sam", "visibility": "private", "score": 0, "updated_at": "2026-12-05T12:00:00Z" });
            let reply = json!({ "memories": [row("mem-me", "local", "user/sam"), row("box/mem-repo", "box", "repo/acme/app")], "machines": [{ "name": "local", "state": "connected" }, { "name": "box", "state": "connected" }] });
            Ok(super::memory_data::MemoryList::from_json(&reply))
        }
        fn user(&self) -> Result<super::data::User, String> {
            Ok(super::data::User { name: "sam".into(), configured: self.configured })
        }
    }

    fn personal_view(
        cx: &mut gpui::TestAppContext,
        configured: bool,
    ) -> (Arc<PersonalFake>, gpui::Entity<DriveView>, std::rc::Rc<std::cell::RefCell<Vec<super::DriveEvent>>>, &mut gpui::VisualTestContext) {
        cx.update(ktrlr_shell::init);
        let fake = Arc::new(PersonalFake { configured, asked: Mutex::new(Vec::new()) });
        let backend: Arc<dyn Backend> = fake.clone();
        let (view, cx) = cx.add_window_view(|window, cx| {
            let mut view = DriveView::new(backend, &json!({}), window, cx);
            view.open(Some("box/drive/personal".into()), None, window, cx);
            view
        });
        let events = std::rc::Rc::new(std::cell::RefCell::new(Vec::new()));
        let log = events.clone();
        cx.update(|_, cx| cx.subscribe(&view, move |_, event: &super::DriveEvent, _| log.borrow_mut().push(event.clone())).detach());
        cx.run_until_parked();
        cx.update(|window, cx| window.draw(cx).clear(cx));
        (fake, view, events, cx)
    }

    #[gpui::test]
    fn the_personal_project_lists_your_own_memories_and_asks_for_your_name_until_it_is_set(cx: &mut gpui::TestAppContext) {
        let (fake, view, events, cx) = personal_view(cx, false);
        assert!(fake.asked.lock().unwrap().iter().all(|q| q.mine && q.machine.is_none()), "box's personal project asks for mine on every machine");
        view.update(cx, |v, _| assert_eq!(v.listed_memories(), ["mem-me", "box/mem-repo"]));
        let memories = cx.debug_bounds("drive-memories").expect("the Memories row");
        let hint = cx.debug_bounds("drive-personal-name").expect("a line asks for the name while daemon.json has none");
        assert!(hint.top() >= memories.bottom(), "it sits under the Memories row");
        cx.simulate_click(hint.center(), gpui::Modifiers::none());
        cx.run_until_parked();
        assert!(matches!(events.borrow().last(), Some(super::DriveEvent::Run { name: "app.welcome", .. })), "{:?}", events.borrow());
    }

    #[gpui::test]
    fn a_named_user_sees_no_name_prompt(cx: &mut gpui::TestAppContext) {
        let (_, _, _, cx) = personal_view(cx, true);
        assert!(cx.debug_bounds("drive-memories").is_some());
        assert!(cx.debug_bounds("drive-personal-name").is_none());
    }

    #[gpui::test]
    fn a_memory_selected_before_the_project_list_loads_stays_selected(cx: &mut gpui::TestAppContext) {
        cx.update(ktrlr_shell::init);
        let fake = Arc::new(Fake { entries: Mutex::new(vec![]), body: Mutex::new(String::new()), modified: Mutex::new(String::new()) });
        let backend: Arc<dyn Backend> = fake.clone();
        let (view, cx) = cx.add_window_view(|window, cx| {
            let mut view = DriveView::new(backend, &json!({}), window, cx);
            view.open(Some("local/drive/hay-kot/ktrlr".into()), None, window, cx);
            view.open_memories(Some("local/mem-build".into()), window, cx);
            view
        });
        cx.run_until_parked();
        view.update(cx, |v, _| {
            assert_eq!(v.listed_memories(), ["mem-build", "box/mem-ports"]);
            assert_eq!(v.selected_memory(), Some("mem-build"), "a qualified local id selects the bare row, and the list that came after kept it");
        });
    }

    #[gpui::test]
    fn a_memory_event_reads_the_list_again(cx: &mut gpui::TestAppContext) {
        cx.update(ktrlr_shell::init);
        let fake = Arc::new(Fake { entries: Mutex::new(vec![]), body: Mutex::new(String::new()), modified: Mutex::new(String::new()) });
        let backend: Arc<dyn Backend> = fake.clone();
        let (view, cx) = cx.add_window_view(|window, cx| DriveView::new(backend, &json!({}), window, cx));
        cx.run_until_parked();
        view.update_in(cx, |v, window, cx| v.open_memories(None, window, cx));
        cx.run_until_parked();
        let before = MEMORY_LISTS.load(std::sync::atomic::Ordering::Relaxed);
        view.update_in(cx, |v, window, cx| v.changed(window, cx));
        cx.run_until_parked();
        crate::daemon::count_memory_change_for_test();
        view.update_in(cx, |v, window, cx| v.changed(window, cx));
        cx.run_until_parked();
        assert!(MEMORY_LISTS.load(std::sync::atomic::Ordering::Relaxed) > before, "the list is read again after a memory event");
        view.update(cx, |v, _| assert_eq!(v.listed_memories().len(), 2));
    }

    fn made() -> Vec<(String, String)> {
        testing::made(|made| made.iter().map(|m| (m.project.clone(), m.path.clone())).collect())
    }

    fn no_web_view(_: &Arc<dyn Backend>, _: &str, _: &str, _: WebEvents, _: &mut gpui::Window, _: &mut gpui::App) -> Option<Box<dyn WebSurface>> {
        None
    }

    #[test]
    fn an_empty_drive_says_so_instead_of_loading() {
        use super::{Load, no_project};
        assert!(no_project(&Load::Ready(Projects::default())).starts_with("No Drive projects"));
        assert_eq!(no_project(&Load::Loading), "Loading…");
        assert_eq!(no_project(&Load::Failed("x".into())), "Pick a project");
    }

    #[test]
    fn the_header_leaves_the_title_to_a_body_that_opens_with_it() {
        assert!(super::starts_with_heading("\n# Runs\nbody", "Runs"));
        assert!(!super::starts_with_heading("intro\n# Runs", "Runs"));
        assert!(!super::starts_with_heading("## Runs", "Runs"));
    }

    #[test]
    fn a_code_file_asks_for_its_extension_and_a_bare_name_for_itself() {
        use crate::markdown::highlight::language_of;
        assert_eq!(language_of("src/main.rs"), "rs");
        assert_eq!(language_of("ops/Makefile"), "Makefile");
        assert_eq!(language_of(".env"), ".env", "a dot file has no extension");
        assert_eq!(language_of("a/b.test.ts"), "ts");
    }

    /// hc-urf5w57q: a file that is not Markdown opens in a read-only code editor, which keeps
    /// its place when the file changes on disk and is replaced for another file.
    #[gpui::test]
    fn a_code_file_opens_read_only_in_an_editor(cx: &mut gpui::TestAppContext) {
        cx.update(ktrlr_shell::init);
        let fake = Arc::new(Fake { entries: Mutex::new(vec![entry("src/main.rs", Kind::Other)]), body: Mutex::new("fn main() {}\n".into()), modified: Mutex::new("2026-12-05T12:00:00Z".into()) });
        let backend: Arc<dyn Backend> = fake.clone();
        let (view, cx) = cx.add_window_view(|window, cx| DriveView::new(backend, &json!({}), window, cx));
        cx.run_until_parked();
        view.update_in(cx, |v, window, cx| v.read("src/main.rs".into(), window, cx));
        cx.run_until_parked();
        let editor = view.update(cx, |v, cx| {
            assert!(v.markdown.is_none(), "code is not read as Markdown");
            let (_, editor) = v.code.clone().expect("an editor");
            editor.update(cx, |e, _| assert!(!e.is_editable() && e.value().as_ref() == "fn main() {}\n"));
            editor
        });
        cx.update(|window, cx| window.draw(cx).clear(cx));

        *fake.body.lock().unwrap() = "fn main() { run() }\n".into();
        view.update_in(cx, |v, window, cx| v.read("src/main.rs".into(), window, cx));
        cx.run_until_parked();
        view.update(cx, |v, cx| {
            let (_, again) = v.code.clone().unwrap();
            assert_eq!(again.entity_id(), editor.entity_id(), "the same file keeps its editor");
            assert_eq!(again.read(cx).value().as_ref(), "fn main() { run() }\n");
        });
        view.update_in(cx, |v, window, cx| v.read("Makefile".into(), window, cx));
        cx.run_until_parked();
        view.update(cx, |v, _| assert_ne!(v.code.as_ref().unwrap().1.entity_id(), editor.entity_id(), "another file, another language"));
    }

    /// t-5c5zg2qh: after an upgrade a restored Drive pane stayed on "Loading…" and an empty reader.
    struct Flaky {
        /// The project list it answers in place of its own.
        listed: Mutex<Option<Projects>>,
        fail: std::sync::atomic::AtomicBool,
        entries: Mutex<Vec<Entry>>,
        /// The reads asked, by op.
        asked: Mutex<Vec<&'static str>>,
    }

    impl Backend for Flaky {
        fn projects(&self) -> Result<Projects, String> {
            self.asked.lock().unwrap().push("drive.projects");
            if self.fail.load(std::sync::atomic::Ordering::SeqCst) {
                return Err("no ktrl daemon answers".into());
            }
            if let Some(listed) = &*self.listed.lock().unwrap() {
                return Ok(listed.clone());
            }
            Ok(Projects {
                projects: vec![Project {
                    id: "local/drive/hay-kot/ktrlr".into(),
                    machine: "local".into(),
                    kind: super::data::ProjectKind::Repo,
                    name: "hay-kot/ktrlr".into(),
                    documents: 1,
                    root: None,
                }],
                unreachable: vec![],
            })
        }

        fn list(&self, _: &str) -> Result<Vec<Entry>, String> {
            if self.fail.load(std::sync::atomic::Ordering::SeqCst) {
                return Err("the daemon is starting".into());
            }
            Ok(self.entries.lock().unwrap().clone())
        }

        fn read(&self, project: &str, path: &str) -> Result<Document, ReadError> {
            self.asked.lock().unwrap().push("drive.read");
            if self.fail.load(std::sync::atomic::Ordering::SeqCst) {
                return Err(ReadError::Other("the daemon is starting".into()));
            }
            Ok(Document {
                project: project.into(),
                path: path.into(),
                kind: Kind::Markdown,
                title: Some("Plan".into()),
                front_matter: None,
                body_line: 1,
                body: "# Plan\n".into(),
                modified: "2026-12-05T12:00:00Z".into(),
                pixels: None,
            })
        }

        fn file(&self, _: &str, path: &str) -> Result<FileBytes, FileError> {
            Err(FileError::NotFound(path.into()))
        }

        fn mkdir(&self, _: &str, _: &str) -> Result<Vec<String>, WriteError> {
            unreachable!("no test writes through Flaky")
        }

        fn move_to(&self, _: &str, _: &str, _: &str, _: bool) -> Result<Moved, WriteError> {
            unreachable!("no test writes through Flaky")
        }

        fn delete(&self, _: &str, _: &str) -> Result<(), WriteError> {
            unreachable!("no test writes through Flaky")
        }

        fn memories(&self, _: &super::memory_data::MemoryQuery) -> Result<super::memory_data::MemoryList, String> {
            if self.fail.load(std::sync::atomic::Ordering::SeqCst) {
                return Err("no ktrl daemon answers".into());
            }
            Ok(super::memory_data::MemoryList::from_json(
                &json!({ "memories": [{ "id": "mem-a", "machine": "local", "scope": "repo/hay-kot/ktrlr", "title": "Build through just", "kind": "lesson", "status": "active", "updated_at": "2026-12-05T12:00:00Z" }], "machines": [{ "name": "local", "state": "connected" }] }),
            ))
        }
    }

    fn restored(cx: &mut gpui::TestAppContext, fail: bool) -> (Arc<Flaky>, gpui::Entity<DriveView>, &mut gpui::VisualTestContext) {
        restored_while(cx, fail, || false)
    }

    /// `restored`, with the daemon's starting state this view sees.
    fn restored_while(cx: &mut gpui::TestAppContext, fail: bool, starting: fn() -> bool) -> (Arc<Flaky>, gpui::Entity<DriveView>, &mut gpui::VisualTestContext) {
        cx.update(ktrlr_shell::init);
        let flaky =
            Arc::new(Flaky { fail: std::sync::atomic::AtomicBool::new(fail), entries: Mutex::new(vec![entry("plans/plan.md", Kind::Markdown)]), asked: Mutex::default(), listed: Mutex::default() });
        let backend: Arc<dyn Backend> = flaky.clone();
        let props = json!({ "project": "local/drive/hay-kot/ktrlr", "path": "plans/plan.md" });
        let (view, cx) = cx.add_window_view(|window, cx| {
            let mut view = DriveView::new(backend, &props, window, cx);
            view.daemon_starting = starting;
            view
        });
        cx.run_until_parked();
        (flaky, view, cx)
    }

    #[gpui::test]
    fn a_markdown_image_is_read_beside_its_document_through_the_backend(cx: &mut gpui::TestAppContext) {
        cx.update(ktrlr_shell::init);
        let fake =
            Arc::new(Fake { entries: Mutex::new(vec![]), body: Mutex::new("# Plan\n\n![shot](../shots/a.png) ![web](https://example.com/b.png)\n".into()), modified: Mutex::new(String::new()) });
        let backend: Arc<dyn Backend> = fake.clone();
        let props = json!({ "machine": "box", "file": "/srv/images-test/notes/plan.md" });
        let (_view, cx) = cx.add_window_view(|window, cx| DriveView::new(backend, &props, window, cx));
        cx.run_until_parked();
        cx.update(|window, cx| window.draw(cx).clear(cx));
        cx.run_until_parked();
        let asked: Vec<_> = FILES_ASKED.lock().unwrap().iter().filter(|(_, path)| path.contains("images-test")).cloned().collect();
        assert_eq!(asked, vec![("file::box::".to_owned(), "/srv/images-test/shots/a.png".to_owned())], "the relative image is read on the file's machine, beside the file; a web image is not");
    }

    #[gpui::test]
    fn a_linked_file_reads_again_when_its_machine_says_it_changed(cx: &mut gpui::TestAppContext) {
        cx.update(ktrlr_shell::init);
        let fake = Arc::new(Fake { entries: Mutex::new(vec![]), body: Mutex::new("# First\n".into()), modified: Mutex::new(String::new()) });
        let backend: Arc<dyn Backend> = fake.clone();
        let props = json!({ "machine": "box", "file": "/srv/live-test/plan.md" });
        let (view, cx) = cx.add_window_view(|window, cx| DriveView::new(backend, &props, window, cx));
        cx.run_until_parked();
        *fake.body.lock().unwrap() = "# Second\n".into();
        let body = |v: &DriveView| match &v.document {
            Some(super::Load::Ready(doc)) => doc.body.clone(),
            _ => panic!("the file is read"),
        };
        crate::daemon::count_file_change_for_test("box", "/srv/live-test/plan.md");
        view.update_in(cx, |v, window, cx| v.changed(window, cx));
        cx.run_until_parked();
        assert_eq!(view.read_with(cx, |v, _| body(v)), "# Second\n", "file.changed for the file reads it again");
    }

    #[gpui::test]
    fn a_linked_file_opens_alone_through_its_machine(cx: &mut gpui::TestAppContext) {
        cx.update(ktrlr_shell::init);
        let fake = Arc::new(Fake { entries: Mutex::new(vec![]), body: Mutex::new("# Plan\n".into()), modified: Mutex::new(String::new()) });
        let backend: Arc<dyn Backend> = fake.clone();
        let props = json!({ "machine": "box", "file": "/srv/notes/plan.md" });
        let (view, cx) = cx.add_window_view(|window, cx| DriveView::new(backend, &props, window, cx));
        cx.run_until_parked();
        view.update(cx, |v, _| {
            let Some(super::Load::Ready(doc)) = &v.document else { panic!("the file is read") };
            assert_eq!((doc.project.as_str(), doc.path.as_str()), ("file::box::/srv/notes", "plan.md"), "the file sits in its folder, so a page loads the files beside it");
            assert!(v.markdown.is_some(), "Markdown shows in the reader");
            assert!(v.project.is_none() && matches!(v.projects, super::Load::Loading), "a linked file loads no Drive projects");
        });
        cx.update(|window, cx| window.draw(cx).clear(cx));
        assert!(cx.debug_bounds("drive-more-actions").is_none(), "Drive's actions do not apply to a linked file");
    }

    #[gpui::test]
    fn a_pane_restored_with_a_document_loads_its_tree_and_the_document(cx: &mut gpui::TestAppContext) {
        let (_, view, cx) = restored(cx, false);
        view.update(cx, |v, _| {
            assert!(matches!(v.entries, super::Load::Ready(ref e) if e.len() == 1), "the tree loads, not Loading… forever");
            assert!(matches!(v.document, Some(super::Load::Ready(_))), "the document loads");
        });
    }

    #[gpui::test]
    fn a_failed_load_offers_retry_and_a_reconnect_reads_everything_again(cx: &mut gpui::TestAppContext) {
        let (flaky, view, cx) = restored(cx, true);
        view.update(cx, |v, _| assert!(matches!(v.entries, super::Load::Failed(_)) && matches!(v.document, Some(super::Load::Failed(_)))));
        cx.update(|window, cx| window.draw(cx).clear(cx));
        let retry = cx.debug_bounds("drive-tree-retry").expect("an error with Retry, not Loading…");
        assert!(cx.debug_bounds("drive-reader-retry").is_some());

        flaky.fail.store(false, std::sync::atomic::Ordering::SeqCst);
        cx.simulate_click(retry.center(), gpui::Modifiers::none());
        cx.run_until_parked();
        view.update(cx, |v, _| assert!(matches!(v.entries, super::Load::Ready(_)) && matches!(v.document, Some(super::Load::Ready(_))), "Retry reads it all again"));

        flaky.entries.lock().unwrap().push(entry("plans/next.md", Kind::Markdown));
        crate::daemon::count_connect_for_test();
        view.update_in(cx, |v, window, cx| v.changed(window, cx));
        cx.run_until_parked();
        view.update(cx, |v, _| assert!(matches!(v.entries, super::Load::Ready(ref e) if e.len() == 2), "a reconnect reads the tree again with no drive.changed"));
    }

    #[gpui::test]
    fn a_machine_that_leaves_reads_the_project_list_again_and_leaves_the_tree(cx: &mut gpui::TestAppContext) {
        let (flaky, view, cx) = restored(cx, false);
        flaky.asked.lock().unwrap().clear();
        flaky.entries.lock().unwrap().push(entry("plans/next.md", Kind::Markdown));
        crate::daemon::count_machine_left_for_test();
        for _ in 0..2 {
            view.update_in(cx, |v, window, cx| v.changed(window, cx));
            cx.run_until_parked();
        }
        assert_eq!(*flaky.asked.lock().unwrap(), ["drive.projects"], "the project list is read once, the document is not");
        view.update(cx, |v, _| assert!(matches!(v.entries, super::Load::Ready(ref e) if e.len() == 1), "the open tree is not listed again"));
    }

    #[gpui::test]
    fn the_header_names_the_open_project_while_its_machine_is_offline_and_not_once_it_is_removed(cx: &mut gpui::TestAppContext) {
        const SHARED: &str = "box/drive/shared";
        let (flaky, view, cx) = restored(cx, false);
        let shared = Project { id: SHARED.into(), machine: "box".into(), kind: super::data::ProjectKind::Shared, name: "shared".into(), documents: 1, root: None };
        *flaky.listed.lock().unwrap() = Some(Projects { projects: vec![shared], unreachable: vec![] });
        view.update_in(cx, |v, window, cx| {
            v.load_projects(window, cx);
            v.open(Some(SHARED.into()), Some("plans/plan.md".into()), window, cx);
        });
        cx.run_until_parked();
        let named = |v: &DriveView, cx: &gpui::App| v.picker.read(cx).selected().map(|item| item.value.to_string());
        view.update(cx, |v, cx| assert_eq!(named(v, cx).as_deref(), Some(SHARED)));

        *flaky.listed.lock().unwrap() = Some(Projects { projects: vec![], unreachable: vec![("box".into(), "ssh timed out".into())] });
        crate::daemon::count_machine_left_for_test();
        view.update_in(cx, |v, window, cx| v.changed(window, cx));
        cx.run_until_parked();
        view.update(cx, |v, cx| {
            assert_eq!(named(v, cx).as_deref(), Some(SHARED), "offline: the header still names the project whose tree shows");
            assert!(matches!(v.entries, super::Load::Ready(_)) && v.missing_project().is_none(), "offline: the tree stays");
        });

        *flaky.listed.lock().unwrap() = Some(Projects { projects: vec![], unreachable: vec![] });
        crate::daemon::count_machine_left_for_test();
        view.update_in(cx, |v, window, cx| v.changed(window, cx));
        cx.run_until_parked();
        view.update(cx, |v, cx| {
            assert_eq!(v.missing_project(), Some(SHARED), "removed: the tree says the project is not there");
            assert_eq!(named(v, cx), None, "removed: the header names no project");
            assert!(matches!(v.document, Some(super::Load::Ready(_))), "removed: the open document stays readable");
        });
    }

    /// t-idt5rde9: a failed load is tried again on any daemon news, and a launch brings many at once. A retry that is
    /// still running is not asked again: each Drive view once sent drive.projects and drive.read twice or more per
    /// failure while the daemon started.
    #[gpui::test]
    fn a_failed_load_is_not_asked_again_while_its_retry_runs(cx: &mut gpui::TestAppContext) {
        let (flaky, view, cx) = restored(cx, true);
        view.update(cx, |v, _| assert!(matches!(v.projects, super::Load::Failed(_)) && matches!(v.document, Some(super::Load::Failed(_)))));
        flaky.fail.store(false, std::sync::atomic::Ordering::SeqCst);
        flaky.asked.lock().unwrap().clear();
        view.update_in(cx, |v, window, cx| {
            v.changed(window, cx);
            v.changed(window, cx);
        });
        cx.run_until_parked();
        let asked = flaky.asked.lock().unwrap().clone();
        assert_eq!(asked.iter().filter(|op| **op == "drive.projects").count(), 1, "{asked:?}");
        assert_eq!(asked.iter().filter(|op| **op == "drive.read").count(), 1, "{asked:?}");
        view.update(cx, |v, _| assert!(matches!(v.projects, super::Load::Ready(_)) && matches!(v.document, Some(super::Load::Ready(_)))));
    }

    /// t-ppvmjhj1: a Drive page that opens before its daemon answers shows Loading, not an error with Retry, and
    /// loads the project list, the tree, the document and the memory list once the daemon connects, with no click.
    #[gpui::test]
    fn drive_opened_before_the_daemon_answers_loads_when_it_connects(cx: &mut gpui::TestAppContext) {
        let (flaky, view, cx) = restored_while(cx, true, || true);
        cx.update(|window, cx| window.draw(cx).clear(cx));
        view.update(cx, |v, _| assert!(matches!(v.projects, super::Load::Failed(_)) && matches!(v.entries, super::Load::Failed(_)), "no daemon yet"));
        for retry in ["drive-tree-retry", "drive-reader-retry", "drive-projects-retry"] {
            assert!(cx.debug_bounds(retry).is_none(), "{retry}: Loading while the daemon starts, not an error");
        }
        view.update_in(cx, |v, window, cx| v.open_memories(None, window, cx));
        cx.run_until_parked();
        view.update(cx, |v, _| {
            assert!(v.memories.list.is_none(), "the memory list waits for the project's scope");
            assert!(v.missing_project().is_none(), "a project list that failed says nothing about the project");
        });
        flaky.fail.store(false, std::sync::atomic::Ordering::SeqCst);
        view.update(cx, |v, _| v.daemon_starting = || false);
        crate::daemon::count_connect_for_test();
        view.update_in(cx, |v, window, cx| v.changed(window, cx));
        cx.run_until_parked();
        view.update(cx, |v, _| {
            assert!(matches!(v.projects, super::Load::Ready(_)), "the projects load on the connect");
            assert!(matches!(v.entries, super::Load::Ready(_)), "the tree loads");
            assert!(matches!(&v.memories.list, Some((_, super::Load::Ready(list))) if list.rows.len() == 1), "the memory list loads");
        });
    }

    /// t-ppvmjhj1: a project no machine has says so, in the tree and the memory list, instead of a Retry that cannot
    /// help and a Loading that never ends.
    #[gpui::test]
    fn a_project_no_machine_has_says_so_instead_of_loading(cx: &mut gpui::TestAppContext) {
        let (_, view, cx) = restored(cx, false);
        view.update_in(cx, |v, window, cx| {
            v.open(Some("local/drive/acme/app".into()), None, window, cx);
            v.open_memories(None, window, cx);
        });
        cx.run_until_parked();
        cx.update(|window, cx| window.draw(cx).clear(cx));
        view.update(cx, |v, _| assert_eq!(v.missing_project(), Some("local/drive/acme/app")));
        assert!(cx.debug_bounds("drive-tree-retry").is_none(), "no Retry: reading again cannot find it");
        view.update_in(cx, |v, window, cx| v.open(Some("box/drive/acme/app".into()), None, window, cx));
        cx.run_until_parked();
        view.update(cx, |v, _| assert_eq!(v.missing_project(), Some("box/drive/acme/app"), "a machine that answered without it"));
    }

    /// t-vs8xubmq: a machine that can't be reached shows in a strip under the tree, and nothing above it moves.
    #[gpui::test]
    fn an_unreachable_machine_shows_in_a_strip_under_the_tree_without_moving_it(cx: &mut gpui::TestAppContext) {
        let (_, view, cx) = restored(cx, false);
        cx.update(|window, cx| window.draw(cx).clear(cx));
        assert!(cx.debug_bounds("drive-machine-errors").is_none(), "no strip while every machine answers");
        let picker = cx.debug_bounds("drive-picker").expect("the picker is in the top row");
        let recent = cx.debug_bounds("drive-recent").expect("the tree shows");
        assert!(picker.top() < recent.top(), "one header row above the tree");

        view.update(cx, |v, cx| {
            let shown = match &v.projects {
                super::Load::Ready(p) => p.projects.clone(),
                _ => vec![],
            };
            v.projects = super::Load::Ready(Projects { projects: shown, unreachable: vec![("lab-strip-test".into(), "the transport ended".into())] });
            cx.notify();
        });
        cx.update(|window, cx| window.draw(cx).clear(cx));
        let strip = cx.debug_bounds("drive-machine-errors").expect("the strip shows the unreachable machine");
        assert_eq!(cx.debug_bounds("drive-recent"), Some(recent), "the tree did not move");
        assert_eq!(cx.debug_bounds("drive-picker"), Some(picker), "the header did not move");
        assert!(strip.top() > recent.bottom(), "the strip is under the tree");
    }

    /// t-v55jic91: the project picker belongs to the tree. It sits in the tree's column at the search row's insets,
    /// the tree's edge runs up through the header, and the picker follows the edge as it is dragged. Folded, the
    /// picker goes with the tree. The toggle stays in the header unless the page bar's sidebar button folds this view.
    #[gpui::test]
    fn the_project_picker_sits_in_the_tree_column_and_follows_its_edge(cx: &mut gpui::TestAppContext) {
        use gpui::{Modifiers, MouseButton, point, px};
        let (_, view, cx) = restored(cx, false);
        let draw = |cx: &mut gpui::VisualTestContext| cx.update(|window, cx| window.draw(cx).clear(cx));
        let at = |cx: &mut gpui::VisualTestContext, name: &'static str| cx.debug_bounds(name).unwrap_or_else(|| panic!("nothing drawn as {name}"));
        let near = |a: gpui::Pixels, b: gpui::Pixels| (f32::from(a) - f32::from(b)).abs() < 1.0;
        draw(cx);
        let (picker, search, edge) = (at(cx, "drive-picker"), at(cx, "drive-search"), at(cx, "drive-tree-edge"));
        let toggle = at(cx, "drive-tree-toggle");
        assert!(toggle.left() > edge.center().x && near(picker.center().y, toggle.center().y), "a view the page bar does not fold draws its own toggle in the header, right of the tree's edge");
        view.update(cx, |v, cx| v.set_page_bar_folds_tree(true, cx));
        draw(cx);
        assert!(cx.debug_bounds("drive-tree-toggle").is_none(), "the page bar owns the sidebar button of the view it controls");
        view.update(cx, |v, cx| v.set_page_bar_folds_tree(false, cx));
        draw(cx);
        assert!(near(picker.left(), search.left()), "the picker starts where the search field does: {picker:?} {search:?}");
        assert!(picker.right() <= edge.center().x, "picker left of the tree's edge");
        assert!(edge.top() <= picker.top(), "the edge runs up through the header row");

        let from = edge.center();
        cx.simulate_mouse_down(from, MouseButton::Left, Modifiers::none());
        cx.simulate_mouse_move(point(from.x + px(80.0), from.y), MouseButton::Left, Modifiers::none());
        draw(cx);
        let wider = at(cx, "drive-picker");
        assert!(near(wider.size.width, picker.size.width + px(80.0)), "the picker follows the edge live: {:?} -> {:?}", picker.size.width, wider.size.width);
        cx.simulate_mouse_up(point(from.x + px(80.0), from.y), MouseButton::Left, Modifiers::none());
        cx.run_until_parked();

        view.update(cx, |v, cx| {
            assert!(!v.tree_hidden());
            v.fold_tree(None, cx);
            assert!(v.tree_hidden());
            v.fold_tree(Some(true), cx);
            assert!(v.tree_hidden(), "folding a folded tree keeps it folded");
        });
        draw(cx);
        assert!(cx.debug_bounds("drive-picker").is_none(), "the picker folds away with the tree");
        let folded = at(cx, "drive-tree-toggle");
        assert!(folded.left() < toggle.left() && near(folded.center().y, toggle.center().y), "the toggle stays in the header, at the view's left");
        view.update(cx, |v, cx| {
            v.fold_tree(Some(false), cx);
            assert!(!v.tree_hidden());
        });
        view.update(cx, |v, _| {
            v.tree = super::SideWidth::load(super::TREE);
        });
        crate::mods::set_shared(super::TREE.key.to_owned(), serde_json::Value::Null);
    }

    #[test]
    fn machine_banners_follow_the_live_link() {
        use super::{Load, banners, unreachable_came_back};
        let projects = Load::Ready(Projects { projects: vec![], unreachable: vec![("lab-agent-01".into(), "the transport ended".into())] });
        assert_eq!(banners(&projects, |_| false), ["Couldn't connect to lab-agent-01: the transport ended"]);
        assert!(banners(&projects, |m| m == "lab-agent-01").is_empty(), "connected again: no stale banner");
        assert!(unreachable_came_back(&projects, |m| m == "lab-agent-01"), "and the project list is read again");
        assert!(!unreachable_came_back(&projects, |_| false));
    }

    /// t-ot2x2ch6: the picker lists the scoped machine's projects alone, and the strip names only that machine.
    #[test]
    fn the_picker_and_strip_follow_the_machine_scope() {
        use super::{Load, banners, in_scope};
        let project = |machine: &str| crate::drive_view::data::Project {
            id: format!("{machine}/drive/app"),
            machine: machine.into(),
            kind: crate::drive_view::data::ProjectKind::Repo,
            name: "app".into(),
            documents: 1,
            root: None,
        };
        let list = vec![project("local"), project("box")];
        let ids = |list: &[crate::drive_view::data::Project]| in_scope(list).iter().map(|p| p.id.clone()).collect::<Vec<_>>();
        assert_eq!(ids(&list), ["local/drive/app", "box/drive/app"]);
        let projects = Load::Ready(Projects { projects: vec![], unreachable: vec![("lab".into(), "down".into())] });
        crate::machine_scope::set(Some("box"));
        assert_eq!(ids(&list), ["box/drive/app"]);
        assert!(banners(&projects, |_| false).is_empty(), "lab is not this scope's");
        crate::machine_scope::set(None);
        assert_eq!(banners(&projects, |_| false).len(), 1);
    }

    fn entry(path: &str, kind: Kind) -> Entry {
        Entry { path: path.into(), kind, title: None, modified: String::new(), tags: Vec::new() }
    }

    #[gpui::test]
    fn an_html_document_gets_one_web_view_until_another_document_replaces_it(cx: &mut gpui::TestAppContext) {
        cx.update(ktrlr_shell::init);
        testing::forget();
        let fake = Arc::new(Fake {
            entries: Mutex::new(vec![entry("a.html", Kind::Html), entry("b.html", Kind::Html), entry("c.md", Kind::Markdown)]),
            body: Mutex::new("<p>hi</p>".into()),
            modified: Mutex::new("2026-12-05T12:00:00Z".into()),
        });
        let backend: Arc<dyn Backend> = fake.clone();
        let (view, cx) = cx.add_window_view(|window, cx| {
            let mut view = DriveView::new(backend, &json!({}), window, cx);
            view.web_factory = testing::factory;
            view
        });
        cx.run_until_parked();
        let local = "local/drive/hay-kot/ktrlr";

        view.update_in(cx, |v, window, cx| v.read("a.html".into(), window, cx));
        cx.run_until_parked();
        assert_eq!(made(), [(local.to_owned(), "a.html".to_owned())]);
        view.update(cx, |v, _| assert!(v.shows_web_view() && v.body().is_none(), "the page is not also shown as source"));

        view.update_in(cx, |v, window, cx| v.read("a.html".into(), window, cx));
        cx.run_until_parked();
        assert_eq!(made().len(), 1, "the same document keeps its view");

        view.update_in(cx, |v, window, cx| v.read("b.html".into(), window, cx));
        cx.run_until_parked();
        assert_eq!(made().len(), 2, "another document, another view");

        view.update_in(cx, |v, window, cx| v.read("c.md".into(), window, cx));
        cx.run_until_parked();
        view.update(cx, |v, _| assert!(!v.shows_web_view(), "a Markdown document drops the view"));

        view.update_in(cx, |v, window, cx| v.read("a.html".into(), window, cx));
        cx.run_until_parked();
        assert_eq!(made().len(), 3);
        view.update_in(cx, |v, window, cx| v.open(Some("box/drive/shared".into()), None, window, cx));
        cx.run_until_parked();
        view.update(cx, |v, _| assert!(!v.shows_web_view(), "another project drops the view"));
    }

    #[gpui::test]
    fn a_page_that_asks_for_another_document_opens_it_in_the_pane(cx: &mut gpui::TestAppContext) {
        cx.update(ktrlr_shell::init);
        testing::forget();
        let fake = Arc::new(Fake {
            entries: Mutex::new(vec![entry("a.html", Kind::Html), entry("b.md", Kind::Markdown)]),
            body: Mutex::new("<a href=b.md>b</a>".into()),
            modified: Mutex::new("2026-12-05T12:00:00Z".into()),
        });
        let backend: Arc<dyn Backend> = fake.clone();
        let (view, cx) = cx.add_window_view(|window, cx| {
            let mut view = DriveView::new(backend, &json!({}), window, cx);
            view.web_factory = testing::factory;
            view
        });
        cx.run_until_parked();
        let opened = Rc::new(std::cell::RefCell::new(Vec::new()));
        let log = opened.clone();
        cx.update(|_, cx| cx.subscribe(&view, move |_, event: &super::DriveEvent, _| log.borrow_mut().push(event.clone())).detach());
        view.update_in(cx, |v, window, cx| v.read("a.html".into(), window, cx));
        cx.run_until_parked();
        opened.borrow_mut().clear();

        let open_document = testing::made(|made| made[0].open_document.clone());
        open_document("b.md".into());
        cx.run_until_parked();
        view.update(cx, |v, _| assert_eq!((v.shown().1, v.shows_web_view()), (Some("b.md"), false)));
        assert!(matches!(opened.borrow().last(), Some(super::DriveEvent::Opened { path: Some(path), .. }) if path == "b.md"), "the pane learns of the new document");
    }

    #[gpui::test]
    fn a_page_reloads_once_per_change_of_its_document(cx: &mut gpui::TestAppContext) {
        cx.update(ktrlr_shell::init);
        testing::forget();
        let fake = Arc::new(Fake { entries: Mutex::new(vec![entry("a.html", Kind::Html)]), body: Mutex::new("<p>hi</p>".into()), modified: Mutex::new("2026-12-05T12:00:00Z".into()) });
        let backend: Arc<dyn Backend> = fake.clone();
        let (view, cx) = cx.add_window_view(|window, cx| {
            let mut view = DriveView::new(backend, &json!({}), window, cx);
            view.web_factory = testing::factory;
            view
        });
        cx.run_until_parked();
        let read = |cx: &mut gpui::VisualTestContext| {
            view.update_in(cx, |v, window, cx| v.read("a.html".into(), window, cx));
            cx.run_until_parked();
        };
        let reloads = || testing::made(|made| made[0].reloads.get());

        read(cx);
        assert_eq!(reloads(), 0, "the first load is the surface's own");
        read(cx);
        assert_eq!(reloads(), 0, "a read that finds the same modified leaves the page alone (an asset changed)");

        *fake.modified.lock().unwrap() = "2026-12-05T12:05:00Z".into();
        read(cx);
        assert_eq!(reloads(), 1, "the document changed");
        read(cx);
        assert_eq!(reloads(), 1, "and one change reloads once");
        assert_eq!(made().len(), 1, "the surface stays");

        *fake.modified.lock().unwrap() = "2026-12-05T12:06:00Z".into();
        read(cx);
        assert_eq!(reloads(), 2);
    }

    #[gpui::test]
    fn the_page_taking_the_keyboard_tells_the_window_and_a_drag_covers_the_page(cx: &mut gpui::TestAppContext) {
        cx.update(ktrlr_shell::init);
        testing::forget();
        let fake = Arc::new(Fake { entries: Mutex::new(vec![entry("a.html", Kind::Html)]), body: Mutex::new("<p>hi</p>".into()), modified: Mutex::new("2026-12-05T12:00:00Z".into()) });
        let backend: Arc<dyn Backend> = fake.clone();
        let (view, cx) = cx.add_window_view(|window, cx| {
            let mut view = DriveView::new(backend, &json!({}), window, cx);
            view.web_factory = testing::factory;
            view
        });
        cx.run_until_parked();
        let events = Rc::new(std::cell::RefCell::new(Vec::new()));
        let log = events.clone();
        cx.update(|_, cx| cx.subscribe(&view, move |_, event: &super::DriveEvent, _| log.borrow_mut().push(event.clone())).detach());
        view.update_in(cx, |v, window, cx| v.read("a.html".into(), window, cx));
        cx.run_until_parked();
        cx.update(|window, cx| window.draw(cx).clear(cx));
        assert_eq!(testing::made(|made| made[0].covered.get()), Some(false), "the page is not covered while nothing drags");
        events.borrow_mut().clear();

        let focus = testing::made(|made| made[0].focus.clone());
        // GPUI sends focus events only to an active window.
        cx.update(|window, cx| {
            window.activate_window();
            focus.focus(window, cx);
        });
        cx.update(|window, cx| window.draw(cx).clear(cx));
        cx.run_until_parked();
        assert_eq!(*events.borrow(), [super::DriveEvent::Focused]);

        view.update(cx, |v, _| v.tree.hold_edge_for_test());
        cx.update(|window, cx| window.draw(cx).clear(cx));
        assert_eq!(testing::made(|made| made[0].covered.get()), Some(true), "the tree's resize keeps its mouse moves over the page");
    }

    #[gpui::test]
    fn without_a_web_view_the_source_shows_in_the_code_view(cx: &mut gpui::TestAppContext) {
        cx.update(ktrlr_shell::init);
        let fake = Arc::new(Fake { entries: Mutex::new(vec![entry("a.html", Kind::Html)]), body: Mutex::new("<p>hi</p>\n".into()), modified: Mutex::new("2026-12-05T12:00:00Z".into()) });
        let backend: Arc<dyn Backend> = fake.clone();
        let (view, cx) = cx.add_window_view(|window, cx| {
            let mut view = DriveView::new(backend, &json!({}), window, cx);
            view.web_factory = no_web_view;
            view
        });
        cx.run_until_parked();
        view.update_in(cx, |v, window, cx| v.read("a.html".into(), window, cx));
        cx.run_until_parked();
        view.update(cx, |v, _| {
            assert!(!v.shows_web_view());
            assert_eq!(v.body(), Some("<p>hi</p>\n"), "the source is the document");
            assert_eq!(v.code.as_ref().map(|(path, _)| path.as_str()), Some("a.html"));
        });
        cx.update(|window, cx| window.draw(cx).clear(cx));

        let answers = Rc::new(std::cell::RefCell::new(Vec::new()));
        let log = answers.clone();
        view.update(cx, |v, cx| v.snapshot("none.png".into(), cx, Box::new(move |result| log.borrow_mut().push(result))));
        assert_eq!(*answers.borrow(), [Err("no HTML document on screen".to_owned())]);
    }

    #[gpui::test]
    fn the_view_opens_the_first_local_project_reads_a_document_and_follows_drive_changed(cx: &mut gpui::TestAppContext) {
        cx.update(ktrlr_shell::init);
        let fake = Arc::new(Fake {
            entries: Mutex::new(vec![entry("plans", Kind::Dir), entry("plans/runs.md", Kind::Markdown)]),
            body: Mutex::new("# Runs\n".into()),
            modified: Mutex::new("2026-12-05T12:00:00Z".into()),
        });
        let backend: Arc<dyn Backend> = fake.clone();
        let (view, cx) = cx.add_window_view(|window, cx| DriveView::new(backend, &json!({}), window, cx));
        cx.run_until_parked();
        view.update(cx, |v, _| assert_eq!(v.shown(), (Some("local/drive/hay-kot/ktrlr"), None, vec!["plans".into(), "plans/runs.md".into()]), "local comes first"));

        view.update_in(cx, |v, window, cx| v.read("plans/runs.md".into(), window, cx));
        cx.run_until_parked();
        view.update(cx, |v, _| assert_eq!((v.title().as_deref(), v.body()), (Some("Runs"), Some("# Runs\n"))));

        view.update(cx, |v, cx| v.toggle("plans", cx));
        view.update(cx, |v, _| assert_eq!(v.shown().2, ["plans"], "a folded folder hides what is in it"));
        view.update(cx, |v, cx| v.toggle("plans", cx));

        fake.entries.lock().unwrap().push(entry("plans/new.md", Kind::Markdown));
        *fake.body.lock().unwrap() = "# Runs\nedited\n".into();
        crate::daemon::count_drive_change_for_test(Some("local/drive/hay-kot/ktrlr"));
        view.update_in(cx, |v, window, cx| v.changed(window, cx));
        cx.run_until_parked();
        view.update(cx, |v, _| {
            assert_eq!(v.shown().2, ["plans", "plans/new.md", "plans/runs.md"], "the tree reads again");
            assert_eq!(v.body(), Some("# Runs\nedited\n"), "and so does the open document");
        });

        view.update_in(cx, |v, window, cx| v.open(Some("box/drive/shared".into()), None, window, cx));
        cx.run_until_parked();
        view.update(cx, |v, _| assert_eq!(v.shown(), (Some("box/drive/shared"), None, vec![]), "another machine's project, and the document closes"));
    }

    const DIAGRAMS: &str =
        "# Plan\n\n```mermaid\nflowchart LR\n  A-->B\n```\n\ntext\n\n```mermaid\nsequenceDiagram\n  A->>B: hi\n```\n\n```mermaid\nbad flow\n  oops\n```\n\n- item\n\n  ```mermaid\n  graph TD\n  ```\n";

    fn diagram_view(cx: &mut gpui::TestAppContext) -> (Arc<Mutex<Vec<String>>>, Arc<std::sync::atomic::AtomicUsize>, gpui::Entity<DriveView>, &mut gpui::VisualTestContext) {
        use super::mermaid::{RenderError, testing};
        cx.update(ktrlr_shell::init);
        let requests = Arc::new(Mutex::new(Vec::new()));
        let log = requests.clone();
        let theme = cx.update(|cx| {
            testing::install(cx, move |source| {
                log.lock().unwrap().push(source.to_owned());
                if source.starts_with("bad") { Err(RenderError::Syntax { message: "Parse error on line 2".into(), line: Some(2) }) } else { testing::tiny() }
            })
        });
        let fake = Arc::new(Fake { entries: Mutex::new(vec![entry("plan.md", Kind::Markdown)]), body: Mutex::new(DIAGRAMS.into()), modified: Mutex::new("2026-12-05T12:00:00Z".into()) });
        let backend: Arc<dyn Backend> = fake;
        let (view, cx) = cx.add_window_view(|window, cx| DriveView::new(backend, &json!({}), window, cx));
        cx.run_until_parked();
        view.update_in(cx, |v, window, cx| v.read("plan.md".into(), window, cx));
        cx.run_until_parked();
        (requests, theme, view, cx)
    }

    #[gpui::test]
    fn a_markdown_document_asks_for_each_top_level_mermaid_fence_as_it_loads(cx: &mut gpui::TestAppContext) {
        let (requests, _, _, _) = diagram_view(cx);
        let mut asked = requests.lock().unwrap().clone();
        asked.sort();
        assert_eq!(asked, ["bad flow\n  oops", "flowchart LR\n  A-->B", "sequenceDiagram\n  A->>B: hi"], "the fence in a list item is code and is not asked for");
    }

    #[gpui::test]
    fn the_reader_draws_a_card_for_a_ready_diagram_and_leaves_a_fence_in_a_list_as_code(cx: &mut gpui::TestAppContext) {
        let (requests, _, _, cx) = diagram_view(cx);
        for _ in 0..3 {
            cx.update(|window, cx| window.draw(cx).clear(cx));
            cx.run_until_parked();
        }
        assert!(cx.debug_bounds("mermaid-card").is_some(), "a card in the reader");
        assert!(cx.debug_bounds("mermaid-zoom").is_some_and(|b| b.size.width > gpui::px(0.0)), "its percent shows");
        assert!(cx.debug_bounds("mermaid-marked-line").is_some(), "the refused fence marks line 2");
        assert_eq!(requests.lock().unwrap().len(), 3, "drawing asks for nothing more: the list item's fence stays code");
    }

    #[gpui::test]
    fn dragging_on_a_zoomed_card_pans_it_and_selects_no_document_text(cx: &mut gpui::TestAppContext) {
        use gpui::{Modifiers, MouseButton, point, px};
        let (_, _, view, cx) = diagram_view(cx);
        for _ in 0..3 {
            cx.update(|window, cx| window.draw(cx).clear(cx));
            cx.run_until_parked();
        }
        let plus = cx.debug_bounds("mermaid-zoom-in").expect("a plus button").center();
        for _ in 0..5 {
            cx.simulate_click(plus, Modifiers::none());
            cx.update(|window, cx| window.draw(cx).clear(cx));
            cx.run_until_parked();
        }
        let before = cx.debug_bounds("mermaid-image").expect("the diagram");
        let card = cx.debug_bounds("mermaid-card").expect("the card");
        assert!(before.size.width > card.size.width, "zoomed past the card");
        let start = card.center();
        cx.simulate_mouse_down(start, MouseButton::Left, Modifiers::none());
        cx.simulate_mouse_move(point(start.x - px(20.0), start.y), MouseButton::Left, Modifiers::none());
        cx.update(|window, cx| window.draw(cx).clear(cx));
        let selection = view.update(cx, |v, cx| {
            let state = v.markdown.as_ref().expect("a document").read(cx);
            (state.is_selecting(), state.selected_text())
        });
        cx.simulate_mouse_up(start, MouseButton::Left, Modifiers::none());
        assert_eq!(selection, (false, String::new()), "the drag selects no text");
        assert_ne!(cx.debug_bounds("mermaid-image").expect("the diagram").origin, before.origin, "the diagram moved");
    }

    #[gpui::test]
    fn drive_diagrams_reports_each_fence_and_writes_the_ready_ones(cx: &mut gpui::TestAppContext) {
        let (_, theme, view, cx) = diagram_view(cx);
        let (report, svgs) = view.update(cx, |v, cx| v.diagrams(cx)).unwrap();
        assert_eq!(
            report,
            json!({ "diagrams": [
                { "index": 0, "line": 3, "state": "ready", "width": 200.0, "height": 100.0 },
                { "index": 1, "line": 10, "state": "ready", "width": 200.0, "height": 100.0 },
                { "index": 2, "line": 15, "state": "failed", "error": "Parse error on line 2", "error_line": 2 },
            ] })
        );
        assert_eq!(svgs.iter().map(|(index, svg)| (*index, svg.starts_with("<svg"))).collect::<Vec<_>>(), [(0, true), (1, true)], "a failed one has no SVG");

        theme.store(1, std::sync::atomic::Ordering::SeqCst);
        let (again, _) = view.update(cx, |v, cx| v.diagrams(cx)).unwrap();
        assert_eq!(again["diagrams"][0]["state"], "pending", "a new theme renders again");
    }

    #[gpui::test]
    fn drive_diagrams_needs_a_markdown_document(cx: &mut gpui::TestAppContext) {
        cx.update(ktrlr_shell::init);
        let fake = Arc::new(Fake { entries: Mutex::new(vec![]), body: Mutex::new(String::new()), modified: Mutex::new(String::new()) });
        let backend: Arc<dyn Backend> = fake;
        let (view, cx) = cx.add_window_view(|window, cx| DriveView::new(backend, &json!({}), window, cx));
        cx.run_until_parked();
        assert_eq!(view.update(cx, |v, cx| v.diagrams(cx)).map(|(report, _)| report), Err("no Markdown document on screen".to_owned()));
    }

    #[gpui::test]
    fn a_documents_diagram_gives_the_props_the_full_screen_view_holds(cx: &mut gpui::TestAppContext) {
        let (_, _, view, cx) = diagram_view(cx);
        view.update(cx, |v, _| {
            assert_eq!(v.diagram_props(1, None), Ok(json!({ "project": v.project, "path": "plan.md", "index": 1, "source": "sequenceDiagram\n  A->>B: hi" })));
            assert_eq!(v.diagram_props(9, None), Err("no diagram 9".to_owned()));
            assert_eq!(v.diagram_props(3, None), Err("no diagram 3".to_owned()), "a fence in a list item is no diagram");
            assert_eq!(v.diagram_props(0, Some("held".into())).unwrap()["source"], "held", "the card's own text wins, with no second lookup");
        });
    }

    #[gpui::test]
    fn the_cards_full_screen_button_shows_its_diagram(cx: &mut gpui::TestAppContext) {
        use gpui::Modifiers;
        let (_, _, view, cx) = diagram_view(cx);
        let events = Rc::new(std::cell::RefCell::new(Vec::new()));
        let log = events.clone();
        cx.update(|_, cx| cx.subscribe(&view, move |_, event: &super::DriveEvent, _| log.borrow_mut().push(event.clone())).detach());
        for _ in 0..3 {
            cx.update(|window, cx| window.draw(cx).clear(cx));
            cx.run_until_parked();
        }
        let at = cx.debug_bounds("mermaid-full-screen").expect("a full screen button").center();
        cx.simulate_click(at, Modifiers::none());
        cx.run_until_parked();
        let events = events.borrow();
        let Some(super::DriveEvent::ShowDiagram { index, source }) = events.last() else { panic!("no ShowDiagram in {events:?}") };
        let wanted = super::fences::mermaid_fences(DIAGRAMS);
        assert_eq!(*source, wanted[*index].source, "the index and the text are the same fence's");
    }

    /// A project whose document can be made to vanish, and whose reads and lists can be made to fail.
    #[derive(Default)]
    struct Shelf {
        entries: Mutex<Vec<Entry>>,
        read_error: Mutex<Option<ReadError>>,
        list_fails: std::sync::atomic::AtomicBool,
        /// What the writes were asked, in order.
        writes: Mutex<Vec<String>>,
        /// A refusal every write answers with, until it is cleared.
        write_error: Mutex<Option<WriteError>>,
        /// What `drive.file` sends, by path.
        files: Mutex<Vec<(String, Vec<u8>)>>,
        /// What `drive.search` was asked, as (project, query), and what it answers.
        searches: Mutex<Vec<(String, String)>>,
        hits: Mutex<Vec<super::data::Hit>>,
        /// The body every read answers with, when set.
        body: Mutex<Option<String>>,
        /// The document's comments as the daemon keeps them, and what the comment ops were asked.
        comments: Mutex<super::data::DocComments>,
        comment_calls: Mutex<Vec<String>>,
        /// What `drive.send_comments` refuses with, until it is cleared.
        send_error: Mutex<Option<super::data::SendCommentsError>>,
        /// `drive.comments` fails, as it does before the daemon answers.
        comments_fail: std::sync::atomic::AtomicBool,
        /// How many times `drive.comments` was asked.
        comment_reads: std::sync::atomic::AtomicUsize,
        /// What `glossary.match` answers for any document, and what `glossary.define` knows.
        terms: Mutex<Vec<super::data::Term>>,
        defined: Mutex<Vec<super::data::Term>>,
    }

    impl Shelf {
        fn refusal(&self) -> Result<(), WriteError> {
            self.write_error.lock().unwrap().clone().map_or(Ok(()), Err)
        }
    }

    impl Backend for Shelf {
        fn projects(&self) -> Result<Projects, String> {
            Ok(Projects {
                projects: vec![Project { id: LOCAL.into(), machine: "local".into(), kind: super::data::ProjectKind::Repo, name: "hay-kot/ktrlr".into(), documents: 1, root: Some(ROOT.into()) }],
                unreachable: vec![],
            })
        }

        fn list(&self, _: &str) -> Result<Vec<Entry>, String> {
            if self.list_fails.load(std::sync::atomic::Ordering::SeqCst) {
                return Err("box is offline".into());
            }
            Ok(self.entries.lock().unwrap().clone())
        }

        fn read(&self, project: &str, path: &str) -> Result<Document, ReadError> {
            if let Some(e) = self.read_error.lock().unwrap().clone() {
                return Err(e);
            }
            let kind = if path.ends_with(".html") { Kind::Html } else { Kind::Markdown };
            Ok(Document {
                project: project.into(),
                path: path.into(),
                kind,
                title: Some(path.into()),
                front_matter: None,
                body_line: 1,
                body: self.body.lock().unwrap().clone().unwrap_or_else(|| "# Plan\n".into()),
                modified: String::new(),
                pixels: None,
            })
        }

        /// `[[b]]` and `b.md` point at plans/b.md; every other link points nowhere.
        fn terms(&self, _: &str, _: &str) -> Result<Vec<super::data::Term>, ReadError> {
            Ok(self.terms.lock().unwrap().clone())
        }

        fn define(&self, _: &str, _: &str, names: &[String]) -> Result<Vec<super::data::Term>, ReadError> {
            Ok(self.defined.lock().unwrap().iter().filter(|t| names.iter().any(|n| n.eq_ignore_ascii_case(&t.term))).cloned().collect())
        }

        fn resolve(&self, project: &str, _: &str, names: &[String], paths: &[String]) -> Result<super::data::Resolved, ReadError> {
            let answer = |link: &String, hit: &str| (link.clone(), (link == hit).then(|| super::doc_links::Target { project: project.to_owned(), path: "plans/b.md".into() }));
            Ok(super::data::Resolved { names: names.iter().map(|n| answer(n, "b")).collect(), paths: paths.iter().map(|p| answer(p, "b.md")).collect() })
        }

        fn share(&self, project: &str, path: &str) -> Result<String, WriteError> {
            self.refusal()?;
            self.writes.lock().unwrap().push(format!("share {project} {path}"));
            Ok(format!("https://cloud.example.com/s/{}", path.replace('/', "-")))
        }

        fn search(&self, project: &str, query: &str) -> Result<super::data::Found, ReadError> {
            self.searches.lock().unwrap().push((project.to_owned(), query.to_owned()));
            Ok(super::data::Found { hits: self.hits.lock().unwrap().clone(), indexing: false })
        }

        fn file(&self, _: &str, path: &str) -> Result<FileBytes, FileError> {
            match self.files.lock().unwrap().iter().find(|(p, _)| p == path) {
                Some((_, bytes)) => Ok(FileBytes { bytes: bytes.clone(), mime: "text/markdown".into(), modified: String::new() }),
                None => Err(FileError::NotFound(path.into())),
            }
        }

        fn mkdir(&self, _: &str, path: &str) -> Result<Vec<String>, WriteError> {
            self.writes.lock().unwrap().push(format!("mkdir {path}"));
            self.refusal()?;
            Ok(vec![path.to_owned()])
        }

        fn upload(&self, _: &str, path: &str, bytes: &[u8]) -> Result<String, WriteError> {
            self.writes.lock().unwrap().push(format!("upload {path} {}", bytes.len()));
            self.refusal()?;
            Ok(path.to_owned())
        }

        fn move_to(&self, _: &str, path: &str, to: &str, rename: bool) -> Result<Moved, WriteError> {
            self.writes.lock().unwrap().push(format!("move {path} -> {to} rename={rename}"));
            self.refusal()?;
            Ok(Moved { from: path.to_owned(), to: to.to_owned(), kind: Kind::Markdown, moved: path != to })
        }

        fn delete(&self, _: &str, path: &str) -> Result<(), WriteError> {
            self.writes.lock().unwrap().push(format!("delete {path}"));
            self.refusal()?;
            self.entries.lock().unwrap().retain(|e| e.path != path && !e.path.starts_with(&format!("{path}/")));
            *self.read_error.lock().unwrap() = Some(ReadError::NotFound(format!("no {path}")));
            Ok(())
        }

        fn send(&self, session: &str, text: &str) -> Result<(), WriteError> {
            self.writes.lock().unwrap().push(format!("send {session} {text}"));
            self.refusal()
        }

        fn comments(&self, _: &str, _: &str) -> Result<super::data::DocComments, WriteError> {
            self.comment_reads.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
            if self.comments_fail.load(std::sync::atomic::Ordering::Relaxed) {
                return Err(WriteError { kind: ktrlr_proto::ErrorKind::Unavailable, message: "no ktrl daemon answers".into() });
            }
            Ok(self.comments.lock().unwrap().clone())
        }

        fn comment(&self, _: &str, _: &str, comment: &super::data::NewComment) -> Result<super::data::DocComments, WriteError> {
            self.comment_calls.lock().unwrap().push(format!("comment quote={:?} lines={:?} text={:?} id={:?}", comment.quote, comment.lines, comment.text, comment.id));
            self.refusal()?;
            let mut all = self.comments.lock().unwrap();
            match &comment.id {
                Some(id) => all.draft.iter_mut().filter(|c| c.id == *id).for_each(|c| c.text = comment.text.clone()),
                None => {
                    let id = format!("local/rc-{}", all.draft.len() + 1);
                    all.draft.push(super::data::DocComment {
                        id,
                        text: comment.text.clone(),
                        quote: comment.quote.clone(),
                        sent: false,
                        lines: comment.lines,
                        region: comment.region,
                        anchor: comment.anchor.clone(),
                    });
                }
            }
            Ok(all.clone())
        }

        fn send_comments(&self, project: &str, path: &str, session: &str, note: Option<&str>) -> Result<super::data::SentComments, super::data::SendCommentsError> {
            self.comment_calls.lock().unwrap().push(format!("send_comments {project} {path} {session} note={note:?}"));
            if let Some(e) = self.send_error.lock().unwrap().clone() {
                return Err(e);
            }
            let mut all = self.comments.lock().unwrap();
            let sent = all.draft.len() as u32;
            let moved: Vec<_> = all.draft.drain(..).map(|c| super::data::DocComment { sent: true, ..c }).collect();
            all.sent.extend(moved);
            all.sent_reviews += 1;
            Ok(super::data::SentComments { sent, session: session.to_owned() })
        }

        fn uncomment(&self, _: &str, _: &str, id: &str) -> Result<super::data::DocComments, WriteError> {
            self.comment_calls.lock().unwrap().push(format!("uncomment {id}"));
            self.refusal()?;
            let mut all = self.comments.lock().unwrap();
            all.draft.retain(|c| c.id != id);
            Ok(all.clone())
        }

        fn cloud_reply(&self, project: &str, path: &str, thread: &str, text: &str) -> Result<(), WriteError> {
            self.comment_calls.lock().unwrap().push(format!("cloud_reply {project} {path} {thread} {text:?}"));
            self.refusal()?;
            let mut all = self.comments.lock().unwrap();
            let post = super::data::CloudPost { author: "Demo".into(), agent: None, text: text.to_owned(), deleted: false };
            all.cloud.iter_mut().filter(|t| t.thread == thread).for_each(|t| t.comments.push(post.clone()));
            Ok(())
        }

        fn cloud_resolve(&self, project: &str, path: &str, thread: &str, reopen: bool) -> Result<(), WriteError> {
            self.comment_calls.lock().unwrap().push(format!("cloud_resolve {project} {path} {thread} reopen={reopen}"));
            self.refusal()?;
            let mut all = self.comments.lock().unwrap();
            all.cloud.iter_mut().filter(|t| t.thread == thread).for_each(|t| t.resolved_by = (!reopen).then(|| "Demo".to_owned()));
            Ok(())
        }

        fn discard_comments(&self, _: &str, _: &str) -> Result<super::data::DocComments, WriteError> {
            self.comment_calls.lock().unwrap().push("discard_comments".to_owned());
            self.refusal()?;
            let mut all = self.comments.lock().unwrap();
            all.draft.clear();
            Ok(all.clone())
        }
    }

    const LOCAL: &str = "local/drive/hay-kot/ktrlr";
    /// Absolute on this computer, so a reveal gets as far as the disk.
    const ROOT: &str = if cfg!(windows) { r"C:\srv\drive\hay-kot\ktrlr" } else { "/srv/drive/hay-kot/ktrlr" };

    type Events = Rc<std::cell::RefCell<Vec<super::DriveEvent>>>;

    /// A view on `path` of a `Shelf` that lists `entries`, and what it emitted since.
    /// The window's part: the view, and its open dialog drawn after it, as the window root does.
    struct DialogHost {
        drive: gpui::Entity<DriveView>,
    }

    impl gpui::Render for DialogHost {
        fn render(&mut self, _: &mut gpui::Window, cx: &mut gpui::Context<Self>) -> impl gpui::IntoElement {
            use gpui::{ParentElement as _, Styled as _};
            gpui::div().size_full().child(gpui_base::TextSelectionLayer).child(self.drive.clone()).children(self.drive.read(cx).open_dialog())
        }
    }

    fn shelved<'a>(cx: &'a mut gpui::TestAppContext, path: &str, entries: &[&str]) -> (Arc<Shelf>, gpui::Entity<DriveView>, Events, &'a mut gpui::VisualTestContext) {
        cx.update(ktrlr_shell::init);
        // A path with a trailing slash is a folder.
        let listed = entries.iter().map(|p| match p.strip_suffix('/') {
            Some(folder) => entry(folder, Kind::Dir),
            None => entry(p, Kind::Markdown),
        });
        let shelf = Arc::new(Shelf { entries: Mutex::new(listed.collect()), ..Shelf::default() });
        let backend: Arc<dyn Backend> = shelf.clone();
        let props = json!({ "project": LOCAL, "path": path });
        let (host, cx) = cx.add_window_view(|window, cx| {
            let drive = gpui::AppContext::new(cx, |cx| DriveView::new(backend, &props, window, cx));
            cx.observe(&drive, |_, _, cx| cx.notify()).detach();
            DialogHost { drive }
        });
        let view = host.read_with(cx, |h, _| h.drive.clone());
        cx.run_until_parked();
        let events: Events = Rc::default();
        let log = events.clone();
        cx.update(|_, cx| cx.subscribe(&view, move |_, event: &super::DriveEvent, _| log.borrow_mut().push(event.clone())).detach());
        (shelf, view, events, cx)
    }

    fn opened_path(events: &Events) -> Option<Option<String>> {
        events.borrow().iter().rev().find_map(|e| match e {
            super::DriveEvent::Opened { path, .. } => Some(path.clone()),
            _ => None,
        })
    }

    fn the_move(from: &str, to: &str) -> crate::daemon::Move {
        crate::daemon::Move { from: from.into(), to: to.into() }
    }

    #[gpui::test]
    fn a_move_of_the_open_document_or_of_a_folder_above_it_rewrites_the_path_and_the_pane(cx: &mut gpui::TestAppContext) {
        let (_, view, events, cx) = shelved(cx, "plans/old/a.md", &["plans/old/a.md"]);
        view.update(cx, |v, _| v.folded = ["plans/old".to_owned(), "plans/older".to_owned(), "plans".to_owned()].into());

        view.update_in(cx, |v, window, cx| v.follow(&[the_move("plans/old", "plans/new")], window, cx));
        cx.run_until_parked();
        view.update(cx, |v, _| {
            assert_eq!(v.path.as_deref(), Some("plans/new/a.md"), "a parent folder moved");
            let mut folded: Vec<_> = v.folded.iter().cloned().collect();
            folded.sort();
            assert_eq!(folded, ["plans", "plans/new", "plans/older"], "a folded folder follows, and a sibling that only shares the name's start does not");
            assert!(matches!(v.document, Some(super::Load::Ready(ref d)) if d.path == "plans/new/a.md"), "it is read again under the new path");
        });
        assert_eq!(opened_path(&events), Some(Some("plans/new/a.md".to_owned())), "the pane's props and tab follow through Opened");

        view.update_in(cx, |v, window, cx| v.follow(&[the_move("plans/new/a.md", "plans/new/b.md")], window, cx));
        cx.run_until_parked();
        assert_eq!(opened_path(&events), Some(Some("plans/new/b.md".to_owned())), "the document itself moved");

        events.borrow_mut().clear();
        view.update_in(cx, |v, window, cx| v.follow(&[the_move("plans/new/b.mdx", "x"), the_move("other", "x")], window, cx));
        cx.run_until_parked();
        assert!(events.borrow().is_empty(), "a move that is not the document's neither reads nor announces");
    }

    #[gpui::test]
    fn a_drive_changed_with_moves_reaches_the_view_through_the_daemon_log(cx: &mut gpui::TestAppContext) {
        let (_, view, events, cx) = shelved(cx, "log-test/old/a.md", &["log-test/old/a.md"]);
        crate::daemon::count_drive_moves_for_test("local/drive/someone/else", &[("log-test", "elsewhere")]);
        crate::daemon::count_drive_moves_for_test(LOCAL, &[("log-test/old", "log-test/new")]);
        view.update_in(cx, |v, window, cx| v.changed(window, cx));
        cx.run_until_parked();
        view.update(cx, |v, _| assert_eq!(v.path.as_deref(), Some("log-test/new/a.md"), "only this project's move applies"));
        assert_eq!(opened_path(&events), Some(Some("log-test/new/a.md".to_owned())));

        view.update_in(cx, |v, window, cx| v.changed(window, cx));
        cx.run_until_parked();
        view.update(cx, |v, _| assert_eq!(v.path.as_deref(), Some("log-test/new/a.md"), "a move is applied once"));
    }

    /// A tab that draws its view only once `shown` is set.
    struct Tab {
        drive: gpui::Entity<DriveView>,
        shown: bool,
    }

    impl gpui::Render for Tab {
        fn render(&mut self, _: &mut gpui::Window, _: &mut gpui::Context<Self>) -> impl gpui::IntoElement {
            use gpui::{ParentElement as _, Styled as _};
            gpui::div().size_full().children(self.shown.then(|| self.drive.clone()))
        }
    }

    fn hidden(cx: &mut gpui::TestAppContext, backend: Arc<dyn Backend>, props: serde_json::Value) -> (gpui::Entity<Tab>, gpui::Entity<DriveView>, Events, &mut gpui::VisualTestContext) {
        cx.update(ktrlr_shell::init);
        let (tab, cx) = cx.add_window_view(|window, cx| Tab { drive: gpui::AppContext::new(cx, |cx| DriveView::new(backend, &props, window, cx)), shown: false });
        let view = tab.read_with(cx, |t, _| t.drive.clone());
        let events: Events = Rc::default();
        let log = events.clone();
        cx.update(|_, cx| cx.subscribe(&view, move |_, event: &super::DriveEvent, _| log.borrow_mut().push(event.clone())).detach());
        cx.run_until_parked();
        (tab, view, events, cx)
    }

    fn show(tab: &gpui::Entity<Tab>, cx: &mut gpui::VisualTestContext) {
        tab.update(cx, |t, cx| {
            t.shown = true;
            cx.notify();
        });
        draw(cx);
    }

    fn news(view: &gpui::Entity<DriveView>, cx: &mut gpui::VisualTestContext) {
        view.update_in(cx, |v, window, cx| v.changed(window, cx));
        cx.run_until_parked();
    }

    fn flaky() -> Arc<Flaky> {
        Arc::new(Flaky { fail: std::sync::atomic::AtomicBool::new(false), entries: Mutex::new(vec![entry("plans/plan.md", Kind::Markdown)]), asked: Mutex::default(), listed: Mutex::default() })
    }

    /// t-04bkriaq: every restored pane read at a relaunch, and the one on screen waited behind them.
    #[gpui::test]
    fn a_pane_reads_once_it_is_drawn_and_not_before(cx: &mut gpui::TestAppContext) {
        let flaky = flaky();
        let (tab, view, events, cx) = hidden(cx, flaky.clone(), json!({ "project": LOCAL, "path": "plans/plan.md" }));
        for _ in 0..20 {
            crate::daemon::count_connect_for_test();
            crate::daemon::count_gap_for_test("local");
            crate::daemon::count_drive_change_for_test(Some(LOCAL));
            crate::daemon::count_drive_paths_change_for_test(Some(LOCAL), &["plans/other.md"]);
            news(&view, cx);
        }
        assert!(flaky.asked.lock().unwrap().is_empty(), "no reconnect, change of the whole project or of another document reads it");
        view.read_with(cx, |v, _| {
            assert_eq!((v.project(), v.open_document()), (Some(LOCAL), Some("plans/plan.md")), "commands still find what it is on");
            assert!(matches!(v.entries, super::Load::Loading) && v.document.is_none());
        });
        assert!(events.borrow().is_empty(), "and its tab keeps its name");

        show(&tab, cx);
        let mut asked = flaky.asked.lock().unwrap().clone();
        asked.sort_unstable();
        assert_eq!(asked, ["drive.projects", "drive.read"], "the first draw reads each once");
        view.read_with(cx, |v, _| {
            assert!(matches!(v.entries, super::Load::Ready(_)) && matches!(v.document, Some(super::Load::Ready(_))));
            assert_eq!(v.listed_memories(), ["mem-a"]);
        });
        assert_eq!(opened_path(&events), Some(Some("plans/plan.md".to_owned())));
    }

    #[gpui::test]
    fn a_reconnect_before_the_first_draw_reads_nothing_twice(cx: &mut gpui::TestAppContext) {
        let flaky = flaky();
        let (tab, view, _, cx) = hidden(cx, flaky.clone(), json!({ "project": LOCAL, "path": "plans/plan.md" }));
        crate::daemon::count_connect_for_test();
        show(&tab, cx);
        news(&view, cx);
        assert_eq!(flaky.asked.lock().unwrap().iter().filter(|op| **op == "drive.read").count(), 1);
    }

    #[gpui::test]
    fn a_machine_picked_while_a_pane_is_hidden_counts_once_it_is_drawn(cx: &mut gpui::TestAppContext) {
        crate::machine_scope::set(None);
        let (tab, view, _, cx) = hidden(cx, flaky(), json!({ "project": LOCAL, "path": "plans/plan.md" }));
        crate::machine_scope::set(Some("box"));
        show(&tab, cx);
        draw(cx);
        let project = view.read_with(cx, |v, _| v.project().map(str::to_owned));
        crate::machine_scope::set(None);
        assert_eq!(project, None, "box has no project here, and the pane leaves this computer's");
    }

    #[gpui::test]
    fn a_pane_on_a_project_keeps_its_tabs_name_when_it_is_first_drawn(cx: &mut gpui::TestAppContext) {
        let (tab, view, events, cx) = hidden(cx, flaky(), json!({ "project": LOCAL }));
        show(&tab, cx);
        view.read_with(cx, |v, _| assert!(matches!(v.entries, super::Load::Ready(_)), "the tree loads"));
        assert!(events.borrow().is_empty(), "an Opened without a title would name the tab Drive: {:?}", events.borrow());
    }

    #[gpui::test]
    fn a_change_that_names_a_hidden_document_reads_it(cx: &mut gpui::TestAppContext) {
        let flaky = flaky();
        let (_tab, view, _, cx) = hidden(cx, flaky.clone(), json!({ "project": LOCAL, "path": "plans/plan.md" }));
        crate::daemon::count_drive_paths_change_for_test(Some(LOCAL), &["plans/plan.md"]);
        news(&view, cx);
        assert_eq!(flaky.asked.lock().unwrap().iter().filter(|op| **op == "drive.read").count(), 1, "its title can be new");
    }

    #[gpui::test]
    fn a_hidden_document_that_moves_keeps_its_pane_on_it(cx: &mut gpui::TestAppContext) {
        let (_tab, view, events, cx) = hidden(cx, flaky(), json!({ "project": LOCAL, "path": "plans/plan.md" }));
        crate::daemon::count_drive_moves_for_test(LOCAL, &[("plans", "notes"), ("notes/plan.md", "notes/next.md")]);
        news(&view, cx);
        view.read_with(cx, |v, _| assert_eq!(v.open_document(), Some("notes/next.md")));
        assert_eq!(opened_path(&events), Some(Some("notes/next.md".to_owned())), "the window saves the new path");
    }

    #[gpui::test]
    fn a_hidden_document_that_is_deleted_is_gone_before_anyone_looks(cx: &mut gpui::TestAppContext) {
        let shelf = Arc::new(Shelf::default());
        *shelf.read_error.lock().unwrap() = Some(ReadError::NotFound("no plans/a.md".into()));
        let (_tab, view, events, cx) = hidden(cx, shelf, json!({ "project": LOCAL, "path": "plans/a.md" }));
        crate::daemon::count_drive_paths_change_for_test(Some(LOCAL), &["plans/a.md"]);
        news(&view, cx);
        assert_eq!(gone(&events), [(LOCAL.to_owned(), "plans/a.md".to_owned())]);
    }

    #[gpui::test]
    fn a_linked_file_is_read_and_watched_once_it_is_drawn(cx: &mut gpui::TestAppContext) {
        let fake = Arc::new(Fake { entries: Mutex::new(vec![]), body: Mutex::new("# Plan\n".into()), modified: Mutex::new(String::new()) });
        let (tab, view, _, cx) = hidden(cx, fake, json!({ "machine": "box", "file": "/srv/hidden-test/plan.md" }));
        crate::daemon::count_file_change_for_test("box", "/srv/hidden-test/plan.md");
        crate::daemon::count_connect_for_test();
        news(&view, cx);
        view.read_with(cx, |v, _| assert!(v.document.is_none() && v._file_lease.is_none()));
        show(&tab, cx);
        view.read_with(cx, |v, _| assert!(matches!(v.document, Some(super::Load::Ready(_))) && v._file_lease.is_some()));
    }

    fn gone(events: &Events) -> Vec<(String, String)> {
        events
            .borrow()
            .iter()
            .filter_map(|e| match e {
                super::DriveEvent::Gone { project, path } => Some((project.clone(), path.clone())),
                _ => None,
            })
            .collect()
    }

    #[gpui::test]
    fn a_document_that_reads_not_found_and_is_not_listed_is_gone(cx: &mut gpui::TestAppContext) {
        let (shelf, view, events, cx) = shelved(cx, "plans/a.md", &["plans/a.md", "plans/b.md"]);
        shelf.entries.lock().unwrap().retain(|e| e.path != "plans/a.md");
        *shelf.read_error.lock().unwrap() = Some(ReadError::NotFound("no plans/a.md".into()));
        crate::daemon::count_drive_change_for_test(Some(LOCAL));
        view.update_in(cx, |v, window, cx| v.changed(window, cx));
        cx.run_until_parked();
        assert_eq!(gone(&events), [(LOCAL.to_owned(), "plans/a.md".to_owned())], "an outside delete has no move and still closes the document");
        assert_eq!(opened_path(&events), Some(None), "the pane drops its path");
        view.update(cx, |v, _| assert!(v.path.is_none() && v.document.is_none() && v.markdown.is_none(), "the reader is cleared"));
    }

    #[gpui::test]
    fn a_machine_that_cannot_answer_is_never_read_as_a_delete(cx: &mut gpui::TestAppContext) {
        let (shelf, view, events, cx) = shelved(cx, "plans/a.md", &["plans/a.md"]);
        shelf.list_fails.store(true, std::sync::atomic::Ordering::SeqCst);
        *shelf.read_error.lock().unwrap() = Some(ReadError::NotFound("box is offline".into()));
        view.update_in(cx, |v, window, cx| v.read("plans/a.md".into(), window, cx));
        cx.run_until_parked();
        assert!(gone(&events).is_empty(), "read and list both failed");
        view.update(cx, |v, _| assert!(matches!(v.document, Some(super::Load::Failed(_))) && v.path.as_deref() == Some("plans/a.md")));

        shelf.list_fails.store(false, std::sync::atomic::Ordering::SeqCst);
        *shelf.read_error.lock().unwrap() = Some(ReadError::Other("box is offline".into()));
        shelf.entries.lock().unwrap().clear();
        view.update_in(cx, |v, window, cx| v.read("plans/a.md".into(), window, cx));
        cx.run_until_parked();
        assert!(gone(&events).is_empty(), "a read that failed for another reason is not a missing document");

        *shelf.read_error.lock().unwrap() = Some(ReadError::NotFound("no plans/a.md".into()));
        shelf.entries.lock().unwrap().push(entry("plans/a.md", Kind::Markdown));
        view.update_in(cx, |v, window, cx| v.read("plans/a.md".into(), window, cx));
        cx.run_until_parked();
        assert!(gone(&events).is_empty(), "a list that still has the path says the document is there");
    }

    #[test]
    fn a_rename_goes_to_the_same_folder_and_a_new_folder_inside_its_parent() {
        use super::{child_path, sibling_path};
        assert_eq!(sibling_path("plans/old.md", "new.md"), "plans/new.md");
        assert_eq!(sibling_path("old.md", "new.md"), "new.md");
        assert_eq!(child_path("", "docs"), "docs");
        assert_eq!(child_path("plans", "a/b"), "plans/a/b");
    }

    #[test]
    fn a_machine_that_is_not_connected_says_why_its_writes_are_faded() {
        use super::offline_text;
        assert_eq!(offline_text("local", None), None, "this computer is never offline");
        assert_eq!(offline_text("box", Some(&json!({ "link": "connected" }))), None);
        assert_eq!(offline_text("box", None).as_deref(), Some("box is offline"), "a machine the app does not know is not up");
        assert_eq!(offline_text("box", Some(&json!({ "link": "reconnecting" }))).as_deref(), Some("box is reconnecting"));
        assert_eq!(offline_text("box", Some(&json!({ "link": "not_connected", "error": "ssh closed" }))).as_deref(), Some("box is not connected: ssh closed"));
    }

    fn draw(cx: &mut gpui::VisualTestContext) {
        cx.update(|window, cx| window.draw(cx).clear(cx));
        cx.run_until_parked();
    }

    fn center_of(cx: &mut gpui::VisualTestContext, selector: &'static str) -> gpui::Point<gpui::Pixels> {
        cx.debug_bounds(selector).unwrap_or_else(|| panic!("nothing drawn as {selector}")).center()
    }

    /// Hayden (t-k73ybt64): a Memories row fixed above the tree read as a pin with the scrolled rows as its children.
    #[gpui::test]
    fn the_memories_row_scrolls_with_the_tree_and_the_cursor_row_still_scrolls_into_view(cx: &mut gpui::TestAppContext) {
        let mut paths: Vec<String> = (0..80).map(|n| format!("d{n:02}.md")).collect();
        paths.push("zz.md".into());
        let paths: Vec<&str> = paths.iter().map(String::as_str).collect();
        let (_, _, _, cx) = shelved(cx, "d00.md", &paths);
        draw(cx);
        let before = cx.debug_bounds("drive-memories").expect("the Memories row").top();
        let row = center_of(cx, "drive-row-d00.md");
        cx.simulate_click(row, gpui::Modifiers::none());
        cx.simulate_keystrokes("end");
        draw(cx);
        let height = cx.update(|window, _| window.viewport_size().height);
        let last = cx.debug_bounds("drive-row-zz.md").expect("the last row");
        assert!(last.top() >= gpui::px(0.0) && last.bottom() <= height, "End scrolls the cursor's row into view: {last:?} in {height:?}");
        let after = cx.debug_bounds("drive-memories").map(|b| b.top());
        assert!(after.is_none_or(|top| top < before), "the Memories row went up with the rows: {before:?} -> {after:?}");
    }

    #[gpui::test]
    fn dragging_a_row_onto_a_folder_moves_it_and_offers_undo(cx: &mut gpui::TestAppContext) {
        use gpui::{Modifiers, MouseButton, point, px};
        let (shelf, view, events, cx) = shelved(cx, "plans/a.md", &["notes/", "plans/", "plans/a.md", "plans/b.md"]);
        draw(cx);
        let drag = |cx: &mut gpui::VisualTestContext, from: &'static str, to: &'static str| {
            let (from, to) = (center_of(cx, from), center_of(cx, to));
            cx.simulate_mouse_down(from, MouseButton::Left, Modifiers::none());
            cx.simulate_mouse_move(point(from.x, from.y + px(4.0)), MouseButton::Left, Modifiers::none());
            cx.simulate_mouse_move(to, MouseButton::Left, Modifiers::none());
            draw(cx);
            assert!(cx.debug_bounds("drive-drag").is_some(), "the row in hand is lifted");
            cx.simulate_mouse_up(to, MouseButton::Left, Modifiers::none());
            draw(cx);
        };
        let writes = |shelf: &Shelf| std::mem::take(&mut *shelf.writes.lock().unwrap());

        drag(cx, "drive-row-plans/b.md", "drive-row-notes");
        assert_eq!(writes(&shelf), ["move plans/b.md -> notes/b.md rename=false"]);
        let toast = toasts(&events).pop().expect("a toast");
        assert_eq!(toast["title"], "Moved b.md to notes");
        assert_eq!(toast["actions"], json!([{ "label": "Undo", "name": "drive.move", "args": { "project": LOCAL, "path": "notes/b.md", "to": "plans/b.md" } }]), "Undo moves it back");

        drag(cx, "drive-row-plans/a.md", "drive-files");
        assert_eq!(writes(&shelf), ["move plans/a.md -> a.md rename=false"], "the Files heading is the project's top");
        assert_eq!(view.read_with(cx, |v, _| v.path.clone()).as_deref(), Some("a.md"), "the open document follows its move");

        drag(cx, "drive-row-plans/b.md", "drive-row-plans");
        assert!(writes(&shelf).is_empty(), "a drop on the folder it is in moves nothing");
    }

    #[gpui::test]
    fn files_dropped_from_outside_on_a_folder_are_copied_into_it(cx: &mut gpui::TestAppContext) {
        use gpui::{ExternalPaths, FileDropEvent, InputEvent as _};
        let dir = crate::test_scratch("drive-drop-view");
        std::fs::create_dir_all(dir.join("shots")).unwrap();
        std::fs::write(dir.join("a.md"), b"# dropped").unwrap();
        std::fs::write(dir.join("shots/s.png"), b"png").unwrap();
        let (shelf, view, events, cx) = shelved(cx, "plans/a.md", &["notes/", "plans/", "plans/a.md"]);
        draw(cx);
        let drop = |cx: &mut gpui::VisualTestContext, on: &'static str, paths: Vec<std::path::PathBuf>| {
            let position = center_of(cx, on);
            cx.update(|window, cx| {
                window.dispatch_event(FileDropEvent::Entered { position, paths: ExternalPaths(paths.into()) }.to_platform_input(), cx);
                window.draw(cx).clear(cx);
                window.dispatch_event(FileDropEvent::Submit { position }.to_platform_input(), cx);
            });
            cx.run_until_parked();
            std::mem::take(&mut *shelf.writes.lock().unwrap())
        };

        assert_eq!(drop(cx, "drive-row-notes", vec![dir.join("a.md")]), ["upload notes/a.md 9"]);
        assert_eq!(view.read_with(cx, |v, _| v.path.clone()).as_deref(), Some("notes/a.md"), "one dropped file opens");

        assert_eq!(
            drop(cx, "drive-row-plans", vec![dir.join("a.md"), dir.join("shots")]),
            ["mkdir plans/shots", "upload plans/a 2.md 9", "upload plans/shots/s.png 3"],
            "a taken name gets a number; a folder comes with its files"
        );
        let said = events.borrow().iter().rev().find_map(|e| match e {
            super::DriveEvent::Notice { title, error, .. } => Some((title.clone(), *error)),
            _ => None,
        });
        assert_eq!(said, Some(("Copied 2 files to plans".to_owned(), false)));

        assert_eq!(drop(cx, "drive-files", vec![dir.join("a.md")]), ["upload a.md 9"], "the Files heading is the project's top");
    }

    #[gpui::test]
    fn copied_files_paste_into_the_open_documents_folder(cx: &mut gpui::TestAppContext) {
        use gpui::{ClipboardEntry, ClipboardItem, ExternalPaths};
        use ktrlr_shell::action::ShellAction;
        let dir = crate::test_scratch("drive-paste-files");
        std::fs::write(dir.join("b.md"), b"# b").unwrap();
        let (shelf, view, _, cx) = shelved(cx, "plans/a.md", &["plans/", "plans/a.md"]);
        cx.update(|_, cx| cx.bind_keys([gpui::KeyBinding::new("cmd-v", ShellAction::new("terminal.paste"), None)]));
        draw(cx);
        let row = center_of(cx, "drive-row-plans/a.md");
        cx.simulate_click(row, gpui::Modifiers::none());
        cx.write_to_clipboard(ClipboardItem { entries: vec![ClipboardEntry::ExternalPaths(ExternalPaths(vec![dir.join("b.md")].into()))] });
        cx.simulate_keystrokes("cmd-v");
        cx.run_until_parked();
        assert_eq!(shelf.writes.lock().unwrap().as_slice(), ["upload plans/b.md 3"]);
        assert_eq!(view.read_with(cx, |v, _| v.path.clone()).as_deref(), Some("plans/b.md"), "the pasted file opens");
    }

    #[gpui::test]
    fn a_right_click_on_a_row_opens_its_menu_at_the_pointer_and_changes_nothing_else(cx: &mut gpui::TestAppContext) {
        use super::actions::Target;
        let (_, view, _, cx) = shelved(cx, "plans/a.md", &["plans/", "plans/a.md", "plans/b.md"]);
        draw(cx);
        for (selector, target) in [
            ("drive-row-plans/b.md", Target::Document("plans/b.md".into())),
            ("drive-row-plans", Target::Folder("plans".into())),
            ("drive-recent-plans/b.md", Target::Document("plans/b.md".into())),
            ("drive-files", Target::Root),
        ] {
            let at = center_of(cx, selector);
            cx.simulate_mouse_down(at, gpui::MouseButton::Right, gpui::Modifiers::none());
            cx.simulate_mouse_up(at, gpui::MouseButton::Right, gpui::Modifiers::none());
            view.update(cx, |v, _| {
                let open = v.menu.as_ref().unwrap_or_else(|| panic!("no menu on {selector}"));
                assert_eq!((&open.target, open.at), (&target, crate::ui::MenuAt::Pointer(at)), "{selector}");
                assert_eq!(v.path.as_deref(), Some("plans/a.md"), "a right click selects nothing");
                assert!(v.folded.is_empty(), "and folds nothing");
            });
            view.update(cx, |v, _| v.menu = None);
            draw(cx);
        }
    }

    #[gpui::test]
    fn a_context_menu_takes_arrows_enter_and_escape(cx: &mut gpui::TestAppContext) {
        let (_, view, _, cx) = shelved(cx, "plans/a.md", &["plans/", "plans/a.md", "plans/b.md"]);
        draw(cx);
        let at = center_of(cx, "drive-files");
        cx.simulate_mouse_down(at, gpui::MouseButton::Right, gpui::Modifiers::none());
        cx.simulate_mouse_up(at, gpui::MouseButton::Right, gpui::Modifiers::none());
        draw(cx);
        cx.simulate_keystrokes("escape");
        view.update(cx, |v, _| assert!(v.menu.is_none(), "Esc closes the menu"));
        cx.simulate_mouse_down(at, gpui::MouseButton::Right, gpui::Modifiers::none());
        cx.simulate_mouse_up(at, gpui::MouseButton::Right, gpui::Modifiers::none());
        draw(cx);
        cx.simulate_keystrokes("down enter");
        view.update(cx, |v, _| {
            assert!(v.menu.is_none(), "a pick closes the menu");
            assert!(v.dialog.is_some(), "the root's first item, New folder, opens its name dialog");
        });
    }

    #[gpui::test]
    fn the_tree_takes_arrows_enter_and_folds_and_a_click_clears_the_keyboard_mark(cx: &mut gpui::TestAppContext) {
        let (_, view, _, cx) = shelved(cx, "plans/a.md", &["plans/", "plans/a.md", "plans/b.md"]);
        draw(cx);
        // A click on the folder folds it and gives the tree the keyboard; a second click opens it again.
        let folder = center_of(cx, "drive-row-plans");
        cx.simulate_click(folder, gpui::Modifiers::none());
        cx.simulate_click(folder, gpui::Modifiers::none());
        draw(cx);
        view.update(cx, |v, _| assert!(v.folded.is_empty() && !v.by_keyboard.shows(), "clicks leave no keyboard mark"));
        cx.simulate_keystrokes("down");
        view.update(cx, |v, _| assert_eq!((v.cursor.as_deref(), v.by_keyboard.shows()), (Some("plans/b.md"), true), "Down starts from the open document"));
        cx.simulate_keystrokes("up up left");
        view.update(cx, |v, _| {
            assert_eq!(v.cursor.as_deref(), Some("plans"));
            assert!(v.folded.contains("plans"), "Left folds an open folder");
        });
        cx.simulate_keystrokes("right down");
        view.update(cx, |v, _| {
            assert!(v.folded.is_empty(), "Right opens a folded folder");
            assert_eq!(v.cursor.as_deref(), Some("plans/a.md"));
        });
        cx.simulate_keystrokes("end enter");
        view.update(cx, |v, _| assert_eq!(v.path.as_deref(), Some("plans/b.md"), "Enter opens the file under the cursor"));
        cx.simulate_keystrokes("home enter");
        view.update(cx, |v, _| assert!(v.folded.contains("plans") && v.path.as_deref() == Some("plans/b.md"), "Enter on a folder toggles it and keeps the document"));
        draw(cx);
        let folder = center_of(cx, "drive-row-plans");
        cx.simulate_click(folder, gpui::Modifiers::none());
        view.update(cx, |v, _| assert!(!v.by_keyboard.shows(), "a click clears the keyboard mark"));
    }

    #[gpui::test]
    fn collapse_all_expand_all_and_show_in_tree_fold_the_files_tree(cx: &mut gpui::TestAppContext) {
        let tree = ["plans/", "plans/old/", "plans/old/a.md", "plans/b.md", "notes/", "notes/c.md"];
        let (_, view, _, cx) = shelved(cx, "plans/old/a.md", &tree);
        draw(cx);
        let rows = |cx: &mut gpui::VisualTestContext| view.read_with(cx, |v, _| v.shown().2);
        let all: Vec<String> = ["notes", "notes/c.md", "plans", "plans/old", "plans/old/a.md", "plans/b.md"].map(String::from).into();

        view.update(cx, |v, cx| v.collapse_all(cx));
        assert_eq!(rows(cx), ["notes", "plans"], "collapse all folds every folder");
        view.update(cx, |v, cx| v.expand_all(cx));
        assert_eq!(rows(cx), all, "expand all opens them again");

        view.update(cx, |v, cx| v.collapse_all(cx));
        let shown = view.update_in(cx, |v, window, cx| v.locate(None, false, window, cx));
        assert_eq!(shown, Ok("plans/old/a.md".to_owned()), "the open document by default");
        assert_eq!(rows(cx), ["notes", "plans", "plans/old", "plans/old/a.md", "plans/b.md"], "only the folders above it open");
        view.read_with(cx, |v, _| assert_eq!(v.cursor.as_deref(), Some("plans/old/a.md")));

        view.update(cx, |v, cx| v.expand_all(cx));
        view.update_in(cx, |v, window, cx| v.locate(Some("plans/b.md".into()), true, window, cx)).unwrap();
        assert_eq!(rows(cx), ["notes", "plans", "plans/old", "plans/b.md"], "alone folds every other folder");
        let missing = view.update_in(cx, |v, window, cx| v.locate(Some("gone.md".into()), false, window, cx));
        assert_eq!(missing, Err("no gone.md in this project".to_owned()));

        // The keys: Cmd+Left and Cmd+Right in the tree (Ctrl off macOS), Cmd+Alt+L anywhere in the view.
        let primary = if cfg!(target_os = "macos") { "cmd" } else { "ctrl" };
        view.update(cx, |v, cx| v.expand_all(cx));
        draw(cx);
        let row = center_of(cx, "drive-row-notes/c.md");
        cx.simulate_click(row, gpui::Modifiers::none());
        cx.simulate_keystrokes(&format!("{primary}-left"));
        assert_eq!(rows(cx), ["notes", "plans"]);
        view.read_with(cx, |v, _| assert_eq!(v.cursor.as_deref(), Some("plans"), "the cursor on plans/b.md climbs to the folder that folded over it"));
        cx.simulate_keystrokes(&format!("{primary}-right"));
        assert_eq!(rows(cx), all);
        cx.simulate_keystrokes(&format!("{primary}-left {primary}-alt-l"));
        assert_eq!(rows(cx), ["notes", "notes/c.md", "plans"], "the key shows the document the click opened");
        view.read_with(cx, |v, _| assert!(v.by_keyboard.shows() && v.cursor.as_deref() == Some("notes/c.md"), "with the keyboard mark on it"));
    }

    #[gpui::test]
    fn opening_a_document_opens_the_folders_above_it_and_a_read_again_keeps_the_folds(cx: &mut gpui::TestAppContext) {
        let (_, view, _, cx) = shelved(cx, "plans/old/a.md", &["plans/", "plans/old/", "plans/old/a.md", "notes/", "notes/c.md"]);
        let rows = |cx: &mut gpui::VisualTestContext| view.read_with(cx, |v, _| v.shown().2);
        assert!(rows(cx).contains(&"plans/old/a.md".to_owned()), "a restored pane shows its document");

        view.update(cx, |v, cx| v.collapse_all(cx));
        view.update_in(cx, |v, window, cx| v.open_path("notes/c.md".into(), window, cx));
        cx.run_until_parked();
        assert_eq!(rows(cx), ["notes", "notes/c.md", "plans"], "a document opened from Recent, search or a link shows in the tree");

        view.update(cx, |v, cx| v.collapse_all(cx));
        view.update_in(cx, |v, window, cx| v.read("notes/c.md".into(), window, cx));
        cx.run_until_parked();
        assert_eq!(rows(cx), ["notes", "plans"], "reading the same document again leaves the folds alone");
    }

    #[gpui::test]
    fn opening_a_drive_link_reveals_the_row_in_the_new_project_tree(cx: &mut gpui::TestAppContext) {
        let (shelf, view, _, cx) = shelved(cx, "old.md", &["old.md"]);
        *shelf.entries.lock().unwrap() = vec![entry("plans", Kind::Dir), entry("plans/new.md", Kind::Markdown)];
        view.update_in(cx, |v, window, cx| {
            v.open(Some("box/drive/shared".into()), Some("plans/new.md".into()), window, cx);
            assert!(matches!(v.entries, super::Load::Loading), "the old project's entries cannot serve this path");
        });
        cx.run_until_parked();
        view.read_with(cx, |v, _| {
            assert_eq!(v.project(), Some("box/drive/shared"));
            assert_eq!(v.path.as_deref(), Some("plans/new.md"));
            assert!(v.shown().2.contains(&"plans/new.md".to_owned()));
        });
    }

    #[gpui::test]
    fn every_row_keeps_the_width_of_its_hover_button_slot_whether_hovered_or_not(cx: &mut gpui::TestAppContext) {
        let (_, view, _, cx) = shelved(cx, "plans/a.md", &["plans/", "plans/a.md", "plans/b.md"]);
        draw(cx);
        let slots = ["drive-row-slot-plans", "drive-row-slot-plans/a.md", "drive-recent-slot-plans/a.md", "drive-files-slot"];
        let widths = |cx: &mut gpui::VisualTestContext| -> Vec<gpui::Pixels> { slots.iter().map(|s| cx.debug_bounds(s).unwrap_or_else(|| panic!("no slot {s}")).size.width).collect() };
        let resting = widths(cx);
        assert!(resting.iter().all(|w| *w > gpui::px(0.0)), "the slot is laid out while the button is faded: {resting:?}");
        for (row, slot) in [("drive-row-plans", 0), ("drive-row-plans/a.md", 1), ("drive-recent-plans/a.md", 2), ("drive-files", 3)] {
            let at = center_of(cx, row);
            cx.simulate_mouse_move(at, None::<gpui::MouseButton>, gpui::Modifiers::none());
            draw(cx);
            assert_eq!(widths(cx)[slot], resting[slot], "{row} hovered");
            assert_eq!(widths(cx), resting, "nothing else moved either");
        }
        let _ = view;
    }

    #[gpui::test]
    fn the_more_button_opens_the_same_menu_below_itself_without_acting_on_the_row(cx: &mut gpui::TestAppContext) {
        use super::actions::Target;
        let (_, view, _, cx) = shelved(cx, "plans/a.md", &["plans/", "plans/a.md"]);
        draw(cx);
        let anchor = view.read_with(cx, |v, _| v.anchors.bounds("row-plans")).expect("the button was drawn");
        cx.simulate_click(anchor.center(), gpui::Modifiers::none());
        view.update(cx, |v, _| {
            let open = v.menu.as_ref().expect("a menu");
            assert_eq!((&open.target, open.at), (&Target::Folder("plans".into()), crate::ui::MenuAt::Below(anchor)));
            assert!(v.folded.is_empty(), "the click on the button did not fold its folder");
        });
        draw(cx);
        let heading = view.read_with(cx, |v, _| v.anchors.bounds("files-heading")).expect("the heading's button was drawn");
        cx.simulate_click(heading.center(), gpui::Modifiers::none());
        view.update(cx, |v, _| {
            assert_eq!(v.menu.as_ref().map(|m| m.target.clone()), Some(Target::Root));
            assert!(!v.files_folded, "nor did its click fold the Files section");
        });
    }

    #[gpui::test]
    fn the_more_actions_button_is_in_the_reader_only_while_a_document_is_open(cx: &mut gpui::TestAppContext) {
        use super::actions::Target;
        let (_, view, _, cx) = shelved(cx, "plans/a.md", &["plans/a.md"]);
        draw(cx);
        let anchor = view.read_with(cx, |v, _| v.anchors.bounds("reader-more")).expect("a document is open");
        cx.simulate_click(anchor.center(), gpui::Modifiers::none());
        view.update(cx, |v, _| {
            let open = v.menu.as_ref().expect("a menu");
            assert_eq!((&open.target, open.at), (&Target::Document("plans/a.md".into()), crate::ui::MenuAt::Below(anchor)));
        });

        view.update_in(cx, |v, window, cx| v.document_gone(LOCAL.into(), "plans/a.md".into(), window, cx));
        draw(cx);
        assert!(cx.debug_bounds("drive-more-actions").is_none(), "with no document there is nothing to act on");
    }

    fn name_dialog(view: &gpui::Entity<DriveView>, cx: &mut gpui::VisualTestContext) -> gpui::Entity<super::NameDialog> {
        view.read_with(cx, |v, _| match &v.dialog.as_ref().expect("a dialog is open").entity {
            super::DialogEntity::Name(e) => e.clone(),
            _ => panic!("Move to is open, not a name dialog"),
        })
    }

    fn move_dialog(view: &gpui::Entity<DriveView>, cx: &mut gpui::VisualTestContext) -> gpui::Entity<super::MoveDialog> {
        view.read_with(cx, |v, _| match &v.dialog.as_ref().expect("a dialog is open").entity {
            super::DialogEntity::Move(e) => e.clone(),
            _ => panic!("a name dialog is open, not Move to"),
        })
    }

    fn submit(view: &gpui::Entity<DriveView>, text: &str, cx: &mut gpui::VisualTestContext) {
        let dialog = name_dialog(view, cx);
        dialog.update_in(cx, |d, window, cx| d.set_value_for_test(text, window, cx));
        dialog.update(cx, |d, cx| d.submit_for_test(cx));
        cx.run_until_parked();
    }

    #[gpui::test]
    fn new_folder_asks_for_a_name_sends_it_and_keeps_the_dialog_with_the_ops_refusal(cx: &mut gpui::TestAppContext) {
        use super::actions::{Action, Target};
        let (shelf, view, _, cx) = shelved(cx, "plans/a.md", &["plans/", "plans/a.md"]);
        view.update_in(cx, |v, window, cx| {
            v.folded.insert("plans".into());
            v.run_action(Action::NewFolder, &Target::Folder("plans".into()), window, cx);
        });
        draw(cx);
        let dialog = name_dialog(&view, cx);
        dialog.read_with(cx, |d, cx| assert_eq!(d.value(cx), "New folder"));

        *shelf.write_error.lock().unwrap() = Some(WriteError { kind: ktrlr_proto::ErrorKind::Invalid, message: "\"plans/x\" already exists in hay-kot/ktrlr".into() });
        submit(&view, "x", cx);
        assert_eq!(shelf.writes.lock().unwrap().as_slice(), ["mkdir plans/x"], "the folder is made inside the one the menu was on");
        dialog.read_with(cx, |d, _| assert_eq!(d.error(), Some("\"plans/x\" already exists in hay-kot/ktrlr")));
        view.update(cx, |v, _| assert!(v.dialog.is_some(), "the dialog stays for another try"));

        *shelf.write_error.lock().unwrap() = None;
        submit(&view, "y/z", cx);
        assert_eq!(shelf.writes.lock().unwrap()[1], "mkdir plans/y/z", "a path makes nested folders");
        view.update(cx, |v, _| {
            assert!(v.dialog.is_none(), "an accepted name closes it");
            assert!(!v.folded.contains("plans"), "the folder the new one is in opens");
        });
    }

    #[gpui::test]
    fn new_folder_on_the_root_makes_a_folder_at_the_top(cx: &mut gpui::TestAppContext) {
        use super::actions::{Action, Target};
        let (shelf, view, _, cx) = shelved(cx, "plans/a.md", &["plans/a.md"]);
        view.update_in(cx, |v, window, cx| v.run_action(Action::NewFolder, &Target::Root, window, cx));
        submit(&view, "notes", cx);
        assert_eq!(shelf.writes.lock().unwrap().as_slice(), ["mkdir notes"]);
    }

    #[gpui::test]
    fn rename_selects_the_stem_and_the_open_document_follows_the_reply_at_once(cx: &mut gpui::TestAppContext) {
        let (shelf, view, events, cx) = shelved(cx, "plans/a.md", &["plans/a.md"]);
        view.update_in(cx, |v, window, cx| v.open_rename("plans/a.md".into(), window, cx));
        draw(cx);
        name_dialog(&view, cx).read_with(cx, |d, cx| {
            assert_eq!(d.value(cx), "a.md");
            assert_eq!(d.selected_for_test(cx), 0..1, "a document's extension stays out of the selection");
        });
        submit(&view, "z.md", cx);
        assert_eq!(shelf.writes.lock().unwrap().as_slice(), ["move plans/a.md -> plans/z.md rename=true"]);
        view.update(cx, |v, _| {
            assert!(v.dialog.is_none());
            assert_eq!(v.path.as_deref(), Some("plans/z.md"), "followed with no wait for the daemon's event");
        });
        assert_eq!(opened_path(&events), Some(Some("plans/z.md".to_owned())));
    }

    #[gpui::test]
    fn enter_in_the_dialog_submits_and_escape_cancels_it(cx: &mut gpui::TestAppContext) {
        let (shelf, view, _, cx) = shelved(cx, "plans/a.md", &["plans/a.md"]);
        view.update_in(cx, |v, window, cx| v.open_rename("plans/a.md".into(), window, cx));
        draw(cx);
        cx.simulate_keystrokes("escape");
        view.update(cx, |v, _| assert!(v.dialog.is_none(), "Esc cancels"));
        assert!(shelf.writes.lock().unwrap().is_empty());

        view.update_in(cx, |v, window, cx| v.open_rename("plans/a.md".into(), window, cx));
        draw(cx);
        cx.simulate_keystrokes("enter");
        cx.run_until_parked();
        assert_eq!(shelf.writes.lock().unwrap().as_slice(), ["move plans/a.md -> plans/a.md rename=true"], "Enter takes the name as it stands");
    }

    fn open_move(view: &gpui::Entity<DriveView>, path: &str, cx: &mut gpui::VisualTestContext) {
        view.update_in(cx, |v, window, cx| v.open_move(path.to_owned(), window, cx));
        draw(cx);
    }

    fn click_row(path: &str, count: usize, cx: &mut gpui::VisualTestContext) {
        let position = center_of(cx, Box::leak(format!("drive-move-row-{path}").into_boxed_str()));
        let modifiers = gpui::Modifiers::none();
        cx.simulate_event(gpui::MouseDownEvent { button: gpui::MouseButton::Left, position, modifiers, click_count: count, first_mouse: false });
        cx.simulate_event(gpui::MouseUpEvent { button: gpui::MouseButton::Left, position, modifiers, click_count: count });
        cx.run_until_parked();
    }

    #[gpui::test]
    fn move_to_cannot_pick_the_folder_the_item_is_in_and_a_double_click_moves_it(cx: &mut gpui::TestAppContext) {
        let (shelf, view, events, cx) = shelved(cx, "plans/a.md", &["notes/", "plans/", "plans/a.md"]);
        open_move(&view, "plans/a.md", cx);
        let dialog = move_dialog(&view, cx);
        dialog.read_with(cx, |d, _| assert_eq!(d.highlighted_path_for_test(), Some(""), "the first folder it can go to: the top of the project"));

        click_row("plans", 1, cx);
        dialog.read_with(cx, |d, _| assert_eq!(d.highlighted_path_for_test(), Some(""), "the current folder takes no pick"));
        click_row("plans", 2, cx);
        assert!(shelf.writes.lock().unwrap().is_empty(), "nor a double click");

        click_row("notes", 1, cx);
        dialog.read_with(cx, |d, _| assert_eq!(d.highlighted_path_for_test(), Some("notes")));
        assert!(shelf.writes.lock().unwrap().is_empty(), "one click only picks");
        click_row("notes", 2, cx);
        assert_eq!(shelf.writes.lock().unwrap().as_slice(), ["move plans/a.md -> notes/a.md rename=false"]);
        view.update(cx, |v, _| {
            assert!(v.dialog.is_none());
            assert_eq!(v.path.as_deref(), Some("notes/a.md"), "the open document follows the reply");
        });
        assert_eq!(opened_path(&events), Some(Some("notes/a.md".to_owned())));
    }

    fn agent(id: &str, name: &str, machine: &str, workspace: &str, status: &str) -> (String, serde_json::Value) {
        (
            id.to_owned(),
            json!({ "id": id, "name": name, "machine": machine, "state": "active", "workspace": workspace, "agents": [{ "name": "claude", "state": "running", "view": "terminal", "status": status }] }),
        )
    }

    fn running(view: &gpui::Entity<DriveView>, agents: Vec<(String, serde_json::Value)>, many: bool, cx: &mut gpui::VisualTestContext) {
        let items: std::collections::BTreeMap<String, serde_json::Value> = agents.into_iter().collect();
        view.update(cx, |v, _| v.agent_source = Some(Rc::new(move || (items.clone(), many))));
    }

    fn send_dialog(view: &gpui::Entity<DriveView>, cx: &mut gpui::VisualTestContext) -> gpui::Entity<super::SendToAgentDialog> {
        view.read_with(cx, |v, _| match &v.dialog.as_ref().expect("a dialog is open").entity {
            super::DialogEntity::Send(e) => e.clone(),
            _ => panic!("another dialog is open, not Send to agent"),
        })
    }

    fn open_send(view: &gpui::Entity<DriveView>, cx: &mut gpui::VisualTestContext) {
        view.update_in(cx, |v, window, cx| v.run_action(super::Action::Send, &super::Target::Document("plans/a.md".into()), window, cx));
        draw(cx);
    }

    const READ_A: &str = if cfg!(windows) { r"Read C:\srv\drive\hay-kot\ktrlr\plans\a.md" } else { "Read /srv/drive/hay-kot/ktrlr/plans/a.md" };

    fn ui_row() -> f32 {
        crate::ui::tree::ROW_HEIGHT
    }

    /// t-wlio0z5o: Hayden sent a review to the wrong chat. The reader's own session is preselected under Suggested with
    /// its reason; with none beside it, the document's repo sessions lead.
    #[gpui::test]
    fn send_preselects_the_session_beside_the_reader_then_the_documents_repo(cx: &mut gpui::TestAppContext) {
        let (_shelf, view, _events, cx) = shelved(cx, "plans/a.md", &["plans/a.md"]);
        let repo = |(id, mut item): (String, serde_json::Value), repo: &str| {
            item["repo"] = json!(repo);
            (id, item)
        };
        running(
            &view,
            vec![
                repo(agent("s-1", "alpha", "local", "", "idle"), "acme/other"),
                repo(agent("s-2", "ktrlr work", "local", "", "idle"), "hay-kot/ktrlr"),
                agent("c-1", "Orchestrator", "local", "local/workspace/orc:orchestration", "idle"),
                agent("c-2", "Reviewer", "local", "local/workspace/orc:orchestration", "idle"),
            ],
            false,
            cx,
        );
        view.update(cx, |v, _| v.set_beside(Some("c-2".into())));
        open_send(&view, cx);
        let dialog = send_dialog(&view, cx);
        let (order, picked) = dialog.read_with(cx, |d, _| (d.choices_for_test().iter().map(|c| (c.id.clone(), c.reason)).collect::<Vec<_>>(), d.highlighted_id_for_test().map(str::to_owned)));
        assert_eq!(picked.as_deref(), Some("c-2"), "the session beside the reader is preselected");
        assert_eq!(order[..2], [("c-2".to_owned(), Some(super::Suggest::OPEN_BESIDE)), ("s-2".to_owned(), Some(super::Suggest::SAME_PROJECT))]);
        assert!(cx.debug_bounds("drive-send-reason-c-2").is_some(), "the reason shows on the row");
        view.update_in(cx, |v, window, cx| v.close_dialog(window, cx));

        view.update(cx, |v, _| v.set_beside(None));
        open_send(&view, cx);
        let picked = send_dialog(&view, cx).read_with(cx, |d, _| d.highlighted_id_for_test().map(str::to_owned));
        assert_eq!(picked.as_deref(), Some("s-2"), "no session beside it: the repo's session leads");
    }

    /// t-rb0s3yr9: chips of different widths moved the machine label row by row, the highlight ran past the
    /// chips, and the list cut a row in half. The machine and the status now sit in fixed columns that end one
    /// inset from the list's edge, the highlight spans the list, and the list ends on a whole row.
    #[gpui::test]
    fn the_send_list_keeps_machine_and_status_in_fixed_columns_and_ends_on_a_whole_row(cx: &mut gpui::TestAppContext) {
        let (_shelf, view, _events, cx) = shelved(cx, "plans/a.md", &["plans/a.md"]);
        let statuses = ["working", "idle", "done", "working", "idle", "done", "working", "idle", "done", "idle", "working", "done"];
        let mut agents: Vec<_> = statuses.iter().enumerate().map(|(i, status)| agent(&format!("s-{i:02}"), &format!("session {i:02}"), "local", "", status)).collect();
        agents.push(agent("box/s-far", "far", "box", "", "idle"));
        agents.push(agent("c-1", "notes", "local", "local/workspace/w", "working"));
        running(&view, agents, true, cx);
        open_send(&view, cx);
        let bounds = |cx: &mut gpui::VisualTestContext, name: String| {
            let name: &'static str = Box::leak(name.into_boxed_str());
            cx.debug_bounds(name).unwrap_or_else(|| panic!("nothing drawn as {name}"))
        };
        let list = cx.debug_bounds("drive-send-list").expect("the list is drawn");
        let shown: Vec<String> = (0..4).map(|i| format!("s-{i:02}")).collect();
        let first_row = bounds(cx, format!("drive-send-row-{}", shown[0]));
        for id in &shown {
            let (row, machine, status) = (bounds(cx, format!("drive-send-row-{id}")), bounds(cx, format!("drive-send-machine-{id}")), bounds(cx, format!("drive-send-status-{id}")));
            assert_eq!(
                (machine.left(), status.left(), status.right()),
                (
                    bounds(cx, format!("drive-send-machine-{}", shown[0])).left(),
                    bounds(cx, format!("drive-send-status-{}", shown[0])).left(),
                    bounds(cx, format!("drive-send-status-{}", shown[0])).right()
                ),
                "{id}: the columns do not move with the chip"
            );
            assert_eq!((row.left(), row.right()), (first_row.left(), first_row.right()));
            assert_eq!(row.right() - status.right(), gpui::px(crate::ui::tree::LIST.right()), "{id}: the chip ends one inset from the row's edge");
        }
        assert!(
            (first_row.left() - list.left()).abs() <= gpui::px(1.0) && (list.right() - first_row.right()).abs() <= gpui::px(1.0),
            "rows, and so the highlight, span the list: {first_row:?} in {list:?}"
        );
        let dialog = send_dialog(&view, cx);
        let rows_bottom: Vec<gpui::Pixels> = dialog
            .read_with(cx, |d, _| d.choices_for_test().iter().map(|c| c.id.clone()).collect::<Vec<_>>())
            .into_iter()
            .filter_map(|id| cx.debug_bounds(Box::leak(format!("drive-send-row-{id}").into_boxed_str())).map(|b| b.bottom()))
            .collect();
        let scroller = cx.debug_bounds("drive-send-rows").expect("the rows scroll");
        let inner_bottom = scroller.bottom() - gpui::px(super::dialogs::LIST_PAD_FOR_TEST);
        assert!(rows_bottom.iter().any(|b| (*b - inner_bottom).abs() < gpui::px(0.5)), "a row ends where the list does: {rows_bottom:?}, list inner bottom {inner_bottom:?}");
        assert!(
            rows_bottom.iter().all(|b| (*b - inner_bottom).abs() < gpui::px(0.5) || *b < inner_bottom - gpui::px(1.0) || *b >= inner_bottom + gpui::px(ui_row() - 0.5)),
            "no row is cut in half: {rows_bottom:?}"
        );
        let about = cx.debug_bounds("drive-send-about").expect("the line under the rows");
        assert!(about.top() >= scroller.bottom() && about.bottom() <= list.bottom(), "the line sits inside the list, under the rows");
    }

    #[gpui::test]
    fn send_to_agent_lists_sessions_then_chats_fades_blocked_and_other_machine_rows_and_sends_the_path(cx: &mut gpui::TestAppContext) {
        let (shelf, view, events, cx) = shelved(cx, "plans/a.md", &["plans/a.md"]);
        running(
            &view,
            vec![
                agent("s-1", "build", "local", "", "working"),
                agent("s-2", "stuck", "local", "", "blocked"),
                agent("box/s-3", "far", "box", "", "idle"),
                agent("c-1", "notes", "local", "local/workspace/w", "idle"),
            ],
            true,
            cx,
        );
        open_send(&view, cx);
        let dialog = send_dialog(&view, cx);
        dialog.read_with(cx, |d, _| {
            let rows: Vec<_> = d.choices_for_test().iter().map(|c| (c.id.as_str(), c.chat, c.machine.as_deref(), c.disabled.as_deref())).collect();
            assert_eq!(
                rows,
                [
                    ("s-1", false, Some("This computer"), None),
                    ("box/s-3", false, Some("box"), Some("The document is on local")),
                    ("s-2", false, Some("This computer"), Some("Waiting on a prompt")),
                    ("c-1", true, Some("This computer"), None),
                ]
            );
            assert_eq!(d.highlighted_id_for_test(), Some("s-1"), "the first row that can be picked");
        });

        for (id, count) in [("s-2", 2), ("box/s-3", 2)] {
            let position = center_of(cx, Box::leak(format!("drive-send-row-{id}").into_boxed_str()));
            let modifiers = gpui::Modifiers::none();
            cx.simulate_event(gpui::MouseDownEvent { button: gpui::MouseButton::Left, position, modifiers, click_count: count, first_mouse: false });
            cx.simulate_event(gpui::MouseUpEvent { button: gpui::MouseButton::Left, position, modifiers, click_count: count });
            cx.run_until_parked();
        }
        assert!(shelf.writes.lock().unwrap().is_empty(), "a faded row takes neither a pick nor a double click");
        dialog.read_with(cx, |d, _| assert_eq!(d.highlighted_id_for_test(), Some("s-1")));

        let position = center_of(cx, "drive-send-row-c-1");
        let modifiers = gpui::Modifiers::none();
        cx.simulate_event(gpui::MouseDownEvent { button: gpui::MouseButton::Left, position, modifiers, click_count: 2, first_mouse: false });
        cx.simulate_event(gpui::MouseUpEvent { button: gpui::MouseButton::Left, position, modifiers, click_count: 2 });
        cx.run_until_parked();
        assert_eq!(shelf.writes.lock().unwrap().as_slice(), [format!("send c-1 {READ_A}")], "the absolute path, through session.send with nothing else");
        view.read_with(cx, |v, _| assert!(v.dialog.is_none()));
        assert!(events.borrow().iter().any(|e| matches!(e, super::DriveEvent::Notice { title, error: false, .. } if title == "Sent to notes")));
    }

    #[gpui::test]
    fn send_to_agent_arrows_skip_faded_rows_and_enter_sends_to_a_working_agent(cx: &mut gpui::TestAppContext) {
        let (shelf, view, _, cx) = shelved(cx, "plans/a.md", &["plans/a.md"]);
        running(&view, vec![agent("s-1", "a", "local", "", "idle"), agent("s-2", "b", "local", "", "blocked"), agent("s-3", "c", "local", "", "working")], false, cx);
        open_send(&view, cx);
        let dialog = send_dialog(&view, cx);
        let highlighted = |cx: &mut gpui::VisualTestContext| dialog.read_with(cx, |d, _| d.highlighted_id_for_test().map(str::to_owned));
        assert_eq!(highlighted(cx).as_deref(), Some("s-1"));
        cx.simulate_keystrokes("down");
        assert_eq!(highlighted(cx).as_deref(), Some("s-3"), "the blocked row is skipped");
        cx.simulate_keystrokes("down");
        assert_eq!(highlighted(cx).as_deref(), Some("s-3"), "and the list stops at its end");
        cx.simulate_keystrokes("enter");
        cx.run_until_parked();
        assert_eq!(shelf.writes.lock().unwrap().as_slice(), [format!("send s-3 {READ_A}")]);
    }

    #[gpui::test]
    fn send_to_agent_keeps_the_dialog_open_with_the_daemons_refusal_and_escape_cancels(cx: &mut gpui::TestAppContext) {
        let (shelf, view, _, cx) = shelved(cx, "plans/a.md", &["plans/a.md"]);
        running(&view, vec![agent("s-1", "a", "local", "", "idle")], false, cx);
        *shelf.write_error.lock().unwrap() = Some(WriteError { kind: ktrlr_proto::ErrorKind::Conflict, message: "a is waiting on a prompt".into() });
        open_send(&view, cx);
        cx.simulate_keystrokes("enter");
        cx.run_until_parked();
        let dialog = send_dialog(&view, cx);
        dialog.read_with(cx, |d, _| assert_eq!(d.error(), Some("a is waiting on a prompt")));
        *shelf.write_error.lock().unwrap() = None;
        cx.simulate_keystrokes("enter");
        cx.run_until_parked();
        view.read_with(cx, |v, _| assert!(v.dialog.is_none(), "a second try went through"));
        assert_eq!(shelf.writes.lock().unwrap().len(), 2);

        open_send(&view, cx);
        cx.simulate_keystrokes("escape");
        view.read_with(cx, |v, _| assert!(v.dialog.is_none()));
        assert_eq!(shelf.writes.lock().unwrap().len(), 2, "Esc sends nothing");
    }

    #[gpui::test]
    fn send_to_agent_with_nothing_running_says_so_and_sends_nothing(cx: &mut gpui::TestAppContext) {
        let (shelf, view, _, cx) = shelved(cx, "plans/a.md", &["plans/a.md"]);
        running(&view, vec![], false, cx);
        open_send(&view, cx);
        let dialog = send_dialog(&view, cx);
        dialog.read_with(cx, |d, _| assert!(d.choices_for_test().is_empty() && d.highlighted_id_for_test().is_none()));
        cx.simulate_keystrokes("enter");
        cx.run_until_parked();
        assert!(shelf.writes.lock().unwrap().is_empty());
        view.read_with(cx, |v, _| assert!(v.dialog.is_some(), "the dialog stays for Esc"));
    }

    #[gpui::test]
    fn the_send_command_refuses_another_machines_session_and_toasts_only_when_asked(cx: &mut gpui::TestAppContext) {
        let (shelf, view, events, cx) = shelved(cx, "plans/a.md", &["plans/a.md"]);
        running(&view, vec![agent("s-1", "build", "local", "", "idle"), agent("box/s-3", "far", "box", "", "idle")], true, cx);
        let answers: Rc<std::cell::RefCell<Vec<Result<serde_json::Value, String>>>> = Rc::default();
        let send = |session: &str, toast: bool, cx: &mut gpui::VisualTestContext| {
            let log = answers.clone();
            let session = session.to_owned();
            view.update_in(cx, |v, window, cx| v.send(LOCAL.into(), "plans/a.md".into(), session, Box::new(move |r| log.borrow_mut().push(r)), toast, window, cx));
            cx.run_until_parked();
        };
        let toasts = || events.borrow().iter().filter(|e| matches!(e, super::DriveEvent::Notice { .. })).count();

        send("box/s-3", false, cx);
        assert_eq!(answers.borrow().last().cloned(), Some(Err("The document is on local".to_owned())));
        send("s-1", false, cx);
        assert_eq!(answers.borrow().last().cloned(), Some(Ok(json!({ "project": LOCAL, "path": "plans/a.md", "session": "s-1" }))));
        assert_eq!(shelf.writes.lock().unwrap().as_slice(), [format!("send s-1 {READ_A}")]);
        assert_eq!(toasts(), 0, "ktrlr do reads the reply and gets no toast");
        send("s-1", true, cx);
        assert_eq!(toasts(), 1);
        assert!(events.borrow().iter().any(|e| matches!(e, super::DriveEvent::Notice { title, error: false, .. } if title == "Sent to build")));
    }

    #[gpui::test]
    fn move_to_the_project_folder_names_the_item_alone_and_the_arrows_skip_the_current_folder(cx: &mut gpui::TestAppContext) {
        let (shelf, view, _, cx) = shelved(cx, "plans/a.md", &["notes/", "plans/", "plans/a.md"]);
        open_move(&view, "plans/a.md", cx);
        let dialog = move_dialog(&view, cx);
        let highlighted = |cx: &mut gpui::VisualTestContext| dialog.read_with(cx, |d, _| d.highlighted_path_for_test().map(str::to_owned));
        cx.simulate_keystrokes("down");
        assert_eq!(highlighted(cx).as_deref(), Some("notes"));
        cx.simulate_keystrokes("down");
        assert_eq!(highlighted(cx).as_deref(), Some("notes"), "plans is the current folder, and nothing is after it");
        cx.simulate_keystrokes("up up");
        assert_eq!(highlighted(cx).as_deref(), Some(""));
        cx.simulate_keystrokes("enter");
        cx.run_until_parked();
        assert_eq!(shelf.writes.lock().unwrap().as_slice(), ["move plans/a.md -> a.md rename=false"]);
    }

    #[gpui::test]
    fn move_to_keeps_the_dialog_open_with_the_ops_refusal_and_escape_cancels(cx: &mut gpui::TestAppContext) {
        let (shelf, view, _, cx) = shelved(cx, "plans/a.md", &["notes/", "plans/a.md"]);
        *shelf.write_error.lock().unwrap() = Some(WriteError { kind: ktrlr_proto::ErrorKind::Invalid, message: "\"notes/a.md\" already exists in hay-kot/ktrlr".into() });
        open_move(&view, "plans/a.md", cx);
        let dialog = move_dialog(&view, cx);
        dialog.update(cx, |d, cx| {
            d.pick_for_test("notes", cx);
            d.submit_for_test(cx);
        });
        cx.run_until_parked();
        draw(cx);
        dialog.read_with(cx, |d, _| assert_eq!(d.error(), Some("\"notes/a.md\" already exists in hay-kot/ktrlr")));
        view.update(cx, |v, _| assert!(v.dialog.is_some()));

        *shelf.write_error.lock().unwrap() = None;
        cx.simulate_keystrokes("enter");
        cx.run_until_parked();
        view.update(cx, |v, _| assert!(v.dialog.is_none(), "a second try goes through"));

        open_move(&view, "notes/a.md", cx);
        cx.simulate_keystrokes("escape");
        view.update(cx, |v, _| assert!(v.dialog.is_none(), "Esc cancels"));
        assert_eq!(shelf.writes.lock().unwrap().len(), 2);
    }

    #[gpui::test]
    fn move_to_offers_a_folder_the_project_folder_and_never_the_folders_own_subtree(cx: &mut gpui::TestAppContext) {
        let (_, view, _, cx) = shelved(cx, "plans/a.md", &["plans/", "plans/old/", "other/", "plans/a.md"]);
        open_move(&view, "plans", cx);
        assert!(cx.debug_bounds("drive-move-row-other").is_some());
        assert!(cx.debug_bounds("drive-move-row-").is_some(), "the project folder");
        assert!(cx.debug_bounds("drive-move-row-plans").is_none() && cx.debug_bounds("drive-move-row-plans/old").is_none());
    }

    #[gpui::test]
    fn a_move_command_sends_the_new_path_and_answers_the_reply(cx: &mut gpui::TestAppContext) {
        let (shelf, view, _, cx) = shelved(cx, "plans/a.md", &["notes/", "plans/a.md"]);
        let answer = Rc::new(std::cell::RefCell::new(None));
        let log = answer.clone();
        view.update_in(cx, |v, window, cx| v.move_to(LOCAL.into(), "plans/a.md".into(), "notes/b.md".into(), Box::new(move |r| *log.borrow_mut() = Some(r)), false, window, cx));
        cx.run_until_parked();
        assert_eq!(shelf.writes.lock().unwrap().as_slice(), ["move plans/a.md -> notes/b.md rename=false"]);
        assert_eq!(*answer.borrow(), Some(Ok(json!({ "project": LOCAL, "from": "plans/a.md", "to": "notes/b.md", "kind": "markdown", "moved": true }))));
        view.update(cx, |v, _| assert_eq!(v.path.as_deref(), Some("notes/b.md")));
    }

    #[gpui::test]
    fn the_view_does_not_draw_its_dialog_but_hands_it_to_the_window(cx: &mut gpui::TestAppContext) {
        let (_, view, _, cx) = shelved(cx, "plans/a.md", &["notes/", "plans/a.md"]);
        assert!(view.read_with(cx, |v, _| v.open_dialog().is_none()));
        open_move(&view, "plans/a.md", cx);
        assert!(view.read_with(cx, |v, _| v.open_dialog().is_some()));
        assert!(cx.debug_bounds("drive-move-row-notes").is_some(), "the host draws it");
    }

    #[gpui::test]
    fn delete_from_the_menu_asks_the_window_to_run_it_for_a_person_and_writes_nothing_itself(cx: &mut gpui::TestAppContext) {
        use super::actions::{Action, Target};
        let (shelf, view, events, cx) = shelved(cx, "plans/a.md", &["plans/a.md"]);
        view.update_in(cx, |v, window, cx| v.run_action(Action::Delete, &Target::Document("plans/a.md".into()), window, cx));
        assert!(shelf.writes.lock().unwrap().is_empty(), "the confirm is the window's");
        let events = events.borrow();
        assert!(matches!(events.last(), Some(super::DriveEvent::Run { name: "drive.delete", args }) if *args == json!({ "project": LOCAL, "path": "plans/a.md" })), "{events:?}");
    }

    #[gpui::test]
    fn open_in_terminal_asks_the_window_for_a_space_in_the_folder_on_the_projects_machine(cx: &mut gpui::TestAppContext) {
        use super::actions::{Action, Target};
        let (_, view, events, cx) = shelved(cx, "plans/a.md", &["plans/", "plans/a.md"]);
        view.update_in(cx, |v, window, cx| v.run_action(Action::OpenInTerminal, &Target::Folder("plans".into()), window, cx));
        let asked = events.borrow().iter().rev().find_map(|e| match e {
            super::DriveEvent::Run { name: "space.new", args } => Some(args.clone()),
            super::DriveEvent::Notice { body, .. } => Some(json!({ "notice": body })),
            _ => None,
        });
        assert_eq!(asked, Some(json!({ "folder": super::actions::join(ROOT, "plans"), "machine": "local" })));

        view.update_in(cx, |v, window, cx| v.run_action(Action::OpenInTerminal, &Target::Document("plans/a.md".into()), window, cx));
        let asked = events.borrow().iter().rev().find_map(|e| match e {
            super::DriveEvent::Run { name: "space.new", args } => Some(args.clone()),
            _ => None,
        });
        assert_eq!(asked, Some(json!({ "folder": super::actions::join(ROOT, "plans"), "machine": "local" })), "a document opens its folder");

        view.update_in(cx, |v, window, cx| v.run_action(Action::OpenInEditor, &Target::Document("plans/a.md".into()), window, cx));
        let asked = events.borrow().iter().rev().find_map(|e| match e {
            super::DriveEvent::Run { name: "file.edit", args } => Some(args.clone()),
            _ => None,
        });
        assert_eq!(asked, Some(json!({ "file": super::actions::join(ROOT, "plans/a.md"), "machine": "local" })), "Open in editor names the file on its machine");
    }

    #[gpui::test]
    fn opening_html_in_the_browser_uses_the_local_project_path_and_reports_a_missing_file(cx: &mut gpui::TestAppContext) {
        let path = "plans/missing plan.html";
        let (_, view, events, cx) = shelved(cx, path, &[]);
        view.update_in(cx, |v, window, cx| {
            v.open_top_bar_menu(super::Target::Document(path.into()), crate::ui::MenuAt::Pointer(gpui::Point::default()), window, cx);
            v.pick_menu("open-in-browser", window, cx);
        });
        let absolute = super::actions::join(ROOT, path);
        assert!(
            events
                .borrow()
                .iter()
                .any(|e| matches!(e, super::DriveEvent::Notice { title, body, error: true } if title == "Could not open in browser" && body.starts_with(&format!("cannot open {absolute}:"))))
        );
    }

    #[gpui::test]
    fn the_delete_key_in_the_tree_asks_the_window_to_delete_the_cursor_row_and_refuses_a_full_folder(cx: &mut gpui::TestAppContext) {
        let (shelf, _, events, cx) = shelved(cx, "plans/a.md", &["empty/", "plans/", "plans/a.md", "plans/b.md"]);
        draw(cx);
        let key = if cfg!(target_os = "macos") { "cmd-backspace" } else { "delete" };
        let last_run = |events: &Events| {
            events.borrow().iter().rev().find_map(|e| match e {
                super::DriveEvent::Run { name: "drive.delete", args } => Some(args["path"].clone()),
                _ => None,
            })
        };
        let row = center_of(cx, "drive-row-plans/b.md");
        cx.simulate_click(row, gpui::Modifiers::none());
        cx.simulate_keystrokes(key);
        assert_eq!(last_run(&events), Some(json!("plans/b.md")), "with no cursor, the open document");
        cx.simulate_keystrokes(&format!("home {key}"));
        assert_eq!(last_run(&events), Some(json!("empty")), "the row under the cursor");
        events.borrow_mut().clear();
        cx.simulate_keystrokes(&format!("down {key}"));
        assert_eq!(last_run(&events), None, "a folder that holds anything is not sent");
        assert!(events.borrow().iter().any(|e| matches!(e, super::DriveEvent::Notice { error: true, body, .. } if body == super::actions::NOT_EMPTY)), "and says why");
        assert!(shelf.writes.lock().unwrap().is_empty(), "the confirm is the window's");
    }

    #[gpui::test]
    fn a_delete_command_removes_the_document_and_the_open_one_is_gone_at_once(cx: &mut gpui::TestAppContext) {
        let (shelf, view, events, cx) = shelved(cx, "plans/a.md", &["plans/a.md", "plans/b.md"]);
        let answer = Rc::new(std::cell::RefCell::new(None));
        let log = answer.clone();
        view.update_in(cx, |v, window, cx| v.delete(LOCAL.into(), "plans/a.md".into(), Box::new(move |r| *log.borrow_mut() = Some(r)), false, window, cx));
        cx.run_until_parked();
        assert_eq!(shelf.writes.lock().unwrap().as_slice(), ["delete plans/a.md"]);
        assert_eq!(*answer.borrow(), Some(Ok(json!({ "project": LOCAL, "path": "plans/a.md", "kind": "markdown" }))));
        assert_eq!(gone(&events), [(LOCAL.to_owned(), "plans/a.md".to_owned())], "the open document is cleared without waiting for the watcher");
        view.update(cx, |v, _| assert_eq!(v.shown().2, ["plans/b.md"], "and the tree reads again"));
    }

    #[gpui::test]
    fn a_refused_command_answers_with_the_ops_text_and_raises_a_toast(cx: &mut gpui::TestAppContext) {
        let (shelf, view, events, cx) = shelved(cx, "plans/a.md", &["plans/a.md"]);
        *shelf.write_error.lock().unwrap() = Some(WriteError { kind: ktrlr_proto::ErrorKind::Invalid, message: "folder \"plans\" is not empty; move or delete what is in it first".into() });
        let answer = Rc::new(std::cell::RefCell::new(None));
        let log = answer.clone();
        view.update_in(cx, |v, window, cx| v.delete(LOCAL.into(), "plans".into(), Box::new(move |r| *log.borrow_mut() = Some(r)), true, window, cx));
        cx.run_until_parked();
        let text = "folder \"plans\" is not empty; move or delete what is in it first";
        assert_eq!(*answer.borrow(), Some(Err(text.to_owned())));
        assert!(events.borrow().iter().any(|e| matches!(e, super::DriveEvent::Notice { body, error: true, .. } if body == text)), "a key or a mod has nobody to read the answer");
        view.update(cx, |v, _| assert_eq!(v.path.as_deref(), Some("plans/a.md"), "a refused write changes nothing"));
        let toasts = |events: &std::cell::RefCell<Vec<super::DriveEvent>>| events.borrow().iter().filter(|e| matches!(e, super::DriveEvent::Notice { .. })).count();
        let before = toasts(&events);
        view.update_in(cx, |v, window, cx| v.delete(LOCAL.into(), "plans".into(), Box::new(|_| {}), false, window, cx));
        cx.run_until_parked();
        assert_eq!(toasts(&events), before, "ktrlr do reads the refusal in its reply: no toast");
    }

    #[gpui::test]
    fn rename_and_mkdir_commands_send_what_the_agent_named_and_answer_the_reply(cx: &mut gpui::TestAppContext) {
        let (shelf, view, _, cx) = shelved(cx, "plans/a.md", &["plans/a.md"]);
        let answers = Rc::new(std::cell::RefCell::new(Vec::new()));
        let (one, two) = (answers.clone(), answers.clone());
        view.update_in(cx, |v, window, cx| v.rename(LOCAL.into(), "plans/a.md".into(), " b ".into(), Box::new(move |r| one.borrow_mut().push(r)), false, window, cx));
        cx.run_until_parked();
        view.update_in(cx, |v, window, cx| v.make_folder(LOCAL.into(), "notes/new/".into(), Box::new(move |r| two.borrow_mut().push(r)), false, window, cx));
        cx.run_until_parked();
        assert_eq!(shelf.writes.lock().unwrap().as_slice(), ["move plans/a.md -> plans/b rename=true", "mkdir notes/new"]);
        let answers = answers.borrow();
        assert_eq!(answers[0], Ok(json!({ "project": LOCAL, "from": "plans/a.md", "to": "plans/b", "kind": "markdown", "moved": true })));
        assert_eq!(answers[1], Ok(json!({ "project": LOCAL, "path": "notes/new", "created": ["notes/new"] })));
    }

    #[gpui::test]
    fn copy_path_puts_the_absolute_path_on_the_clipboard_and_reveal_stays_on_this_computer(cx: &mut gpui::TestAppContext) {
        let (_, view, _, cx) = shelved(cx, "plans/a.md", &["plans/a.md"]);
        let reply = view.update(cx, |v, cx| v.copy_path(LOCAL, "plans/a.md", cx));
        let a_md = if cfg!(windows) { r"C:\srv\drive\hay-kot\ktrlr\plans\a.md" } else { "/srv/drive/hay-kot/ktrlr/plans/a.md" };
        assert_eq!(reply, Ok(json!({ "text": a_md })));
        assert_eq!(cx.update(|_, cx| cx.read_from_clipboard()).and_then(|item| item.text()).as_deref(), Some(a_md));
        let root = view.update(cx, |v, cx| v.copy_path(LOCAL, "", cx));
        assert_eq!(root, Ok(json!({ "text": ROOT })), "the root is the project folder");

        view.read_with(cx, |v, _| {
            assert_eq!(v.reveal("box/drive/shared", "a.md"), Err("On box".to_owned()), "the file is on box, not here");
            let error = v.reveal(LOCAL, "plans/a.md").unwrap_err();
            assert!(error.starts_with("Could not find ") && error.ends_with("on disk."), "a path that is not on this disk is never handed to the file manager: {error}");
        });
        let remote = view.update(cx, |v, cx| v.copy_path("box/drive/shared", "a.md", cx));
        assert_eq!(remote, Err(super::actions::NO_ROOT.to_owned()), "a project the list does not know has no path to give");
    }

    #[test]
    fn a_project_path_from_the_list_names_its_machine_when_it_is_another() {
        let project = |id: &str, machine: &str, root: Option<&str>| super::data::Project {
            id: id.into(),
            machine: machine.into(),
            kind: super::data::ProjectKind::Repo,
            name: String::new(),
            documents: 0,
            root: root.map(str::to_owned),
        };
        let list = [project("local/drive/a/app", "local", Some("/srv/drive/a/app")), project("box/drive/shared", "box", Some("/home/demo/drive/shared")), project("old/drive/shared", "old", None)];
        assert_eq!(super::project_path_text(&list, "local/drive/a/app", "plans/a.md"), Ok("/srv/drive/a/app/plans/a.md".to_owned()));
        assert_eq!(super::project_path_text(&list, "box/drive/shared", ""), Ok("box:/home/demo/drive/shared".to_owned()));
        assert_eq!(super::project_path_text(&list, "old/drive/shared", "a.md"), Err(super::actions::NO_ROOT.to_owned()));
        assert_eq!(super::project_path_text(&list, "gone/drive/x", "a.md"), Err("Drive has no project gone/drive/x".to_owned()));
    }

    const FRONT_MATTER_DOC: &[u8] = b"---\ntitle: Plan\n---\n# Plan\r\n";

    fn pick(view: &gpui::Entity<DriveView>, action: super::Action, cx: &mut gpui::VisualTestContext) {
        view.update_in(cx, |v, window, cx| {
            let target = super::Target::Document("plans/a.md".into());
            v.run_action(action, &target, window, cx);
        });
        cx.run_until_parked();
    }

    fn clipboard(cx: &mut gpui::VisualTestContext) -> Option<String> {
        cx.update(|_, cx| cx.read_from_clipboard()).and_then(|item| item.text())
    }

    #[gpui::test]
    fn copy_as_markdown_puts_the_exact_text_with_its_front_matter_on_the_clipboard(cx: &mut gpui::TestAppContext) {
        let (shelf, view, events, cx) = shelved(cx, "plans/a.md", &["plans/a.md"]);
        shelf.files.lock().unwrap().push(("plans/a.md".into(), FRONT_MATTER_DOC.to_vec()));
        pick(&view, super::Action::CopyMarkdown, cx);
        assert_eq!(clipboard(cx).as_deref(), Some("---\ntitle: Plan\n---\n# Plan\r\n"));
        assert!(events.borrow().iter().any(|e| matches!(e, super::DriveEvent::Notice { title, error: false, .. } if title == "Copied as Markdown")), "no menu is open, so a toast says it");
    }

    #[gpui::test]
    fn copy_share_link_asks_the_daemon_and_puts_the_link_on_the_clipboard(cx: &mut gpui::TestAppContext) {
        let (shelf, view, events, cx) = shelved(cx, "plans/a.md", &["plans/a.md"]);
        pick(&view, super::Action::CopyShareLink, cx);
        assert_eq!(clipboard(cx).as_deref(), Some("https://cloud.example.com/s/plans-a.md"));
        assert_eq!(shelf.writes.lock().unwrap().last().map(String::as_str), Some(format!("share {LOCAL} plans/a.md").as_str()), "through cloud.share, never HTTP from the app");
        assert!(events.borrow().iter().any(|e| matches!(e, super::DriveEvent::Notice { title, error: false, .. } if title == "Copied the share link")));

        *shelf.write_error.lock().unwrap() = Some(WriteError { kind: ktrlr_proto::ErrorKind::Invalid, message: "no Ktrlr Cloud token".into() });
        cx.update(|_, cx| cx.write_to_clipboard(gpui::ClipboardItem::new_string("before".into())));
        pick(&view, super::Action::CopyShareLink, cx);
        assert_eq!(clipboard(cx).as_deref(), Some("before"));
        assert!(events.borrow().iter().any(|e| matches!(e, super::DriveEvent::Notice { title, body, error: true } if title == "Couldn't share it" && body.contains("token"))));
    }

    #[gpui::test]
    fn a_file_that_is_not_utf8_or_not_there_does_not_copy_and_says_so(cx: &mut gpui::TestAppContext) {
        let (shelf, view, events, cx) = shelved(cx, "plans/a.md", &["plans/a.md"]);
        shelf.files.lock().unwrap().push(("plans/a.md".into(), vec![b'#', 0xff, 0xfe]));
        cx.update(|_, cx| cx.write_to_clipboard(gpui::ClipboardItem::new_string("before".into())));
        pick(&view, super::Action::CopyMarkdown, cx);
        assert_eq!(clipboard(cx).as_deref(), Some("before"));
        shelf.files.lock().unwrap().clear();
        pick(&view, super::Action::CopyMarkdown, cx);
        let errors: Vec<String> = events
            .borrow()
            .iter()
            .filter_map(|e| match e {
                super::DriveEvent::Notice { title, error: true, .. } => Some(title.clone()),
                _ => None,
            })
            .collect();
        assert_eq!(errors, ["Could not copy plans/a.md.", "Could not copy plans/a.md."]);
    }

    #[gpui::test]
    fn the_top_bar_menu_shows_copied_for_a_moment_then_closes(cx: &mut gpui::TestAppContext) {
        let (shelf, view, events, cx) = shelved(cx, "plans/a.md", &["plans/a.md"]);
        shelf.files.lock().unwrap().push(("plans/a.md".into(), FRONT_MATTER_DOC.to_vec()));
        draw(cx);
        let anchor = view.read_with(cx, |v, _| v.anchors.bounds("reader-more")).expect("a document is open");
        cx.simulate_click(anchor.center(), gpui::Modifiers::none());
        pick(&view, super::Action::CopyMarkdown, cx);
        view.read_with(cx, |v, _| {
            assert_eq!(v.flash, Some(super::Action::CopyMarkdown));
            assert!(v.menu.is_some(), "the menu stays to show the label");
        });
        assert!(!events.borrow().iter().any(|e| matches!(e, super::DriveEvent::Notice { .. })), "no toast from the top bar menu");
        cx.executor().advance_clock(super::actions::FLASH + std::time::Duration::from_millis(50));
        cx.run_until_parked();
        view.read_with(cx, |v, _| assert!(v.flash.is_none() && v.menu.is_none()));
    }

    #[gpui::test]
    fn save_as_markdown_writes_the_exact_bytes_where_the_chooser_says_and_a_cancel_is_silent(cx: &mut gpui::TestAppContext) {
        let dir = crate::test_scratch("drive-save");
        let target = dir.join("out.md");
        let (shelf, view, events, cx) = shelved(cx, "plans/a.md", &["plans/a.md"]);
        shelf.files.lock().unwrap().push(("plans/a.md".into(), FRONT_MATTER_DOC.to_vec()));

        let asked = Rc::new(std::cell::RefCell::new(Vec::new()));
        let log = asked.clone();
        view.update(cx, |v, _| {
            v.save_chooser = Some(Rc::new(move |_, name| {
                log.borrow_mut().push(name.to_owned());
                None
            }))
        });
        pick(&view, super::Action::SaveMarkdown, cx);
        assert_eq!(*asked.borrow(), ["a.md"], "the suggested name is the document's");
        assert!(events.borrow().is_empty(), "a cancelled chooser says nothing");
        assert!(!target.exists());

        let answer = target.clone();
        view.update(cx, |v, _| v.save_chooser = Some(Rc::new(move |_, _| Some(answer.clone()))));
        pick(&view, super::Action::SaveMarkdown, cx);
        assert_eq!(std::fs::read(&target).unwrap(), FRONT_MATTER_DOC);
        assert!(events.borrow().iter().any(|e| matches!(e, super::DriveEvent::Notice { title, error: false, .. } if title == "Saved as Markdown")));

        let missing = dir.join("nope/out.md");
        view.update(cx, |v, _| v.save_chooser = Some(Rc::new(move |_, _| Some(missing.clone()))));
        pick(&view, super::Action::SaveMarkdown, cx);
        assert!(events.borrow().iter().any(|e| matches!(e, super::DriveEvent::Notice { title, error: true, .. } if title == "Could not export plans/a.md.")));
    }

    /// A key binding is dispatched before any key listener, so a parent that handles `tab.rename` would win over a
    /// key handler in the view. The view handles the action itself, where the focus is.
    #[gpui::test]
    fn f2_renames_the_open_document_before_the_windows_tab_rename_sees_it(cx: &mut gpui::TestAppContext) {
        use gpui::{AppContext as _, Context, InteractiveElement as _, IntoElement, ParentElement as _, Render, Styled as _, div};
        use ktrlr_shell::action::ShellAction;

        struct Host {
            drive: gpui::Entity<DriveView>,
            seen: Rc<std::cell::RefCell<Vec<String>>>,
        }
        impl Render for Host {
            fn render(&mut self, _: &mut gpui::Window, cx: &mut Context<Self>) -> impl IntoElement {
                let seen = self.seen.clone();
                let dialog = self.drive.read(cx).open_dialog();
                div().size_full().on_action(cx.listener(move |_, action: &ShellAction, _, _| seen.borrow_mut().push(action.id().to_owned()))).child(self.drive.clone()).children(dialog)
            }
        }

        cx.update(ktrlr_shell::init);
        cx.update(|cx| cx.bind_keys([gpui::KeyBinding::new("f2", ShellAction::new("tab.rename"), None)]));
        let shelf = Arc::new(Shelf { entries: Mutex::new(vec![entry("plans/a.md", Kind::Markdown)]), ..Shelf::default() });
        let backend: Arc<dyn Backend> = shelf.clone();
        let seen = Rc::new(std::cell::RefCell::new(Vec::new()));
        let log = seen.clone();
        let (host, cx) = cx.add_window_view(|window, cx| {
            let props = json!({ "project": LOCAL });
            let drive = cx.new(|cx| DriveView::new(backend, &props, window, cx));
            Host { drive, seen: log }
        });
        cx.run_until_parked();
        let drive = host.read_with(cx, |h, _| h.drive.clone());
        let focus = drive.read_with(cx, |v, _| v.focus.clone());
        cx.update(|window, cx| focus.focus(window, cx));
        draw(cx);

        cx.simulate_keystrokes("f2");
        assert_eq!(*seen.borrow(), ["tab.rename"], "with no document open the key goes on to the window");
        seen.borrow_mut().clear();

        drive.update_in(cx, |v, window, cx| v.open(None, Some("plans/a.md".into()), window, cx));
        cx.run_until_parked();
        draw(cx);
        cx.simulate_keystrokes("f2");
        assert!(seen.borrow().is_empty(), "the window's tab.rename never saw it: {:?}", seen.borrow());
        drive.read_with(cx, |v, _| assert!(v.dialog.is_some(), "Rename is open"));

        // The window draws the dialog beside the view, not in it, so the dialog stops F2 itself.
        draw(cx);
        cx.simulate_keystrokes("f2");
        assert!(seen.borrow().is_empty(), "F2 in the open dialog does not rename the tab: {:?}", seen.borrow());
    }

    fn hit(path: &str, snippet: &str, ranges: &[(usize, usize)]) -> super::data::Hit {
        super::data::Hit {
            project: LOCAL.into(),
            machine: "local".into(),
            path: path.into(),
            kind: Kind::Markdown,
            title: None,
            snippet: snippet.into(),
            ranges: ranges.to_vec(),
            modified: String::new(),
        }
    }

    /// Types into the search field the way a person does: the field has the keyboard, then each key goes in.
    fn type_query(view: &gpui::Entity<DriveView>, text: &str, cx: &mut gpui::VisualTestContext) {
        view.update_in(cx, |v, window, cx| v.search.input.update(cx, |input, cx| input.focus(window, cx)));
        draw(cx);
        cx.simulate_input(text);
    }

    fn settle_debounce(cx: &mut gpui::VisualTestContext) {
        cx.executor().advance_clock(std::time::Duration::from_millis(200));
        cx.run_until_parked();
        draw(cx);
    }

    fn drawn(cx: &mut gpui::VisualTestContext, selector: &'static str) -> bool {
        cx.debug_bounds(selector).is_some()
    }

    #[gpui::test]
    fn typing_runs_one_search_after_the_debounce_in_the_shown_project(cx: &mut gpui::TestAppContext) {
        let (shelf, view, _, cx) = shelved(cx, "plans/a.md", &["plans/", "plans/a.md"]);
        type_query(&view, "pla", cx);
        cx.executor().advance_clock(std::time::Duration::from_millis(100));
        cx.run_until_parked();
        assert!(shelf.searches.lock().unwrap().is_empty(), "the debounce has not run out");
        settle_debounce(cx);
        assert_eq!(shelf.searches.lock().unwrap().as_slice(), [(LOCAL.to_owned(), "pla".to_owned())], "one search for the whole word, in the pane's project");
    }

    #[gpui::test]
    fn results_replace_the_tree_and_escape_brings_it_back(cx: &mut gpui::TestAppContext) {
        let (shelf, view, _, cx) = shelved(cx, "plans/a.md", &["plans/", "plans/a.md", "plans/b.md"]);
        *shelf.hits.lock().unwrap() = vec![hit("plans/b.md", "the plan", &[(4, 8)])];
        draw(cx);
        assert!(drawn(cx, "drive-row-plans/b.md") && !drawn(cx, "drive-hit-0"));
        type_query(&view, "plan", cx);
        settle_debounce(cx);
        assert!(drawn(cx, "drive-hit-0"), "the hit is drawn");
        assert!(!drawn(cx, "drive-row-plans/b.md"), "Recent and Files give way to the hits");
        cx.simulate_keystrokes("escape");
        draw(cx);
        assert!(drawn(cx, "drive-row-plans/b.md") && !drawn(cx, "drive-hit-0"), "Esc clears the field and shows the tree");
        view.read_with(cx, |v, cx| assert!(!v.searching() && v.search.input.read(cx).value().is_empty()));
    }

    #[gpui::test]
    fn no_hits_say_so_and_down_then_enter_opens_the_second_hit(cx: &mut gpui::TestAppContext) {
        let (shelf, view, _, cx) = shelved(cx, "plans/a.md", &["plans/a.md", "plans/b.md"]);
        type_query(&view, "zzz", cx);
        settle_debounce(cx);
        view.read_with(cx, |v, _| assert!(matches!(&v.search.results, Some(Ok(f)) if f.hits.is_empty())));
        assert!(!drawn(cx, "drive-hit-0"));

        *shelf.hits.lock().unwrap() = vec![hit("plans/a.md", "plan one", &[(0, 4)]), hit("plans/b.md", "plan two", &[(0, 4)])];
        type_query(&view, "p", cx);
        settle_debounce(cx);
        cx.simulate_keystrokes("down");
        cx.simulate_keystrokes("enter");
        cx.run_until_parked();
        view.read_with(cx, |v, _| assert_eq!(v.shown().1, Some("plans/b.md")));
    }

    #[gpui::test]
    fn a_reply_for_an_older_query_is_dropped(cx: &mut gpui::TestAppContext) {
        let (shelf, view, _, cx) = shelved(cx, "plans/a.md", &["plans/a.md"]);
        *shelf.hits.lock().unwrap() = vec![hit("plans/a.md", "old", &[])];
        view.update_in(cx, |v, window, cx| {
            v.search.query = "old".into();
            v.run_search(window, cx);
            v.search.query = "older".into();
        });
        cx.run_until_parked();
        assert_eq!(shelf.searches.lock().unwrap().len(), 1);
        view.read_with(cx, |v, _| assert!(v.search.results.is_none(), "the field holds another query by now"));
    }

    #[gpui::test]
    fn opening_a_hit_paints_the_query_words_in_the_reader_and_the_next_document_clears_them(cx: &mut gpui::TestAppContext) {
        let (shelf, view, _, cx) = shelved(cx, "plans/a.md", &["plans/a.md", "plans/b.md"]);
        *shelf.body.lock().unwrap() = Some("The Rollout plan and ROLLOUT notes\n".into());
        *shelf.hits.lock().unwrap() = vec![hit("plans/b.md", "Rollout", &[(0, 7)])];
        type_query(&view, "rollout", cx);
        settle_debounce(cx);
        cx.simulate_keystrokes("enter");
        cx.run_until_parked();
        draw(cx);
        let painted = view.read_with(cx, |v, _| v.painted()).expect("highlights are set once the parse lands");
        assert_eq!(painted.len(), 2, "each occurrence, whatever its case");
        view.update_in(cx, |v, window, cx| v.read("plans/a.md".into(), window, cx));
        cx.run_until_parked();
        view.read_with(cx, |v, _| assert!(v.painted().is_none(), "another document opens without them"));
    }

    fn remark(id: &str, quote: &str, sent: bool) -> super::data::DocComment {
        super::data::DocComment { id: id.into(), text: format!("text of {id}"), quote: quote.into(), sent, lines: None, region: None, anchor: None }
    }

    /// A reader on `plans/a.md` with `body` drawn and its comments read.
    fn commented<'a>(
        cx: &'a mut gpui::TestAppContext,
        body: &str,
        draft: Vec<super::data::DocComment>,
        sent: Vec<super::data::DocComment>,
    ) -> (Arc<Shelf>, gpui::Entity<DriveView>, &'a mut gpui::VisualTestContext) {
        let (shelf, view, _, cx) = shelved(cx, "plans/other.md", &["plans/a.md", "plans/other.md", "plans/b.md"]);
        *shelf.body.lock().unwrap() = Some(body.to_owned());
        *shelf.comments.lock().unwrap() = super::data::DocComments { sent_reviews: usize::from(!sent.is_empty()), draft, sent, cloud: vec![] };
        view.update_in(cx, |v, window, cx| v.read("plans/a.md".into(), window, cx));
        draw(cx);
        draw(cx);
        (shelf, view, cx)
    }

    /// t-habmgjjo: the reader leaves room after a document's last line, so its end scrolls up off the pane's bottom
    /// edge. The same fence written in the body is the person's code, not room.
    #[gpui::test]
    fn a_document_ends_with_room_after_its_last_line(cx: &mut gpui::TestAppContext) {
        let body = format!("# Plan\n\n```{0}\nmy code\n```\n\nThe last line.\n", super::reader::END_LANG);
        let (_, view, cx) = commented(cx, &body, vec![], vec![]);
        let end = cx.debug_bounds("drive-doc-end").expect("the end block is drawn");
        let reader = super::reader::settings();
        let lines = end.size.height / crate::settings::z(reader.text_size * reader.line_spacing);
        assert!((lines - 10.0).abs() < 0.01, "ten lines of room: {lines}");
        let title = cx.debug_bounds("drive-doc-title").expect("the header shows the title");
        assert!(end.top() > title.bottom(), "the room comes after the text");
        select_all(&view, cx);
        let text = view.read_with(cx, |v, cx| v.markdown.as_ref().unwrap().read(cx).selected_text());
        assert!(text.contains("my code") && text.trim_end().ends_with("The last line."), "a fence of that name in the body is the person's code: {text:?}");
    }

    fn select_all(view: &gpui::Entity<DriveView>, cx: &mut gpui::VisualTestContext) {
        let state = view.read_with(cx, |v, _| v.markdown.clone().expect("the reader has a text view"));
        state.update(cx, |s, cx| s.select_all(cx));
    }

    /// The left edge of the reader's text column (`reader::side_padding`).
    fn text_left(reader: gpui::Bounds<gpui::Pixels>) -> gpui::Pixels {
        reader.origin.x + super::reader::side_padding(reader.size.width, crate::settings::z(super::reader::settings().width), crate::settings::z(28.0))
    }

    /// The middle of the body's first line, under the header's title. Found by the layout, not a fixed offset,
    /// so a change to the reader's type keeps the drags on that line.
    fn first_line_y(cx: &mut gpui::VisualTestContext) -> gpui::Pixels {
        let title = cx.debug_bounds("drive-doc-title").expect("the header shows the title");
        let reader = super::reader::settings();
        // The header block's bottom padding (`reader::render_header`), then the gap under a block.
        title.bottom()
            + crate::settings::z(8.0)
            + crate::markdown::typography::paragraph_gap(&reader).to_pixels(cx.update(|window, _| window.rem_size()))
            + crate::settings::z(reader.text_size * reader.line_spacing) * 0.5
    }

    /// A real drag over part of the reader's first line, as a person selects.
    fn drag_over_text(cx: &mut gpui::VisualTestContext) {
        let reader = cx.debug_bounds("drive-reader").expect("the reader is drawn");
        let line = first_line_y(cx);
        let (from, to) = (gpui::point(text_left(reader), line), gpui::point(reader.center().x - gpui::px(100.0), line));
        let none = gpui::Modifiers::none();
        cx.simulate_mouse_move(from, None, none);
        cx.simulate_mouse_down(from, gpui::MouseButton::Left, none);
        draw(cx);
        cx.simulate_mouse_move(to, gpui::MouseButton::Left, none);
        draw(cx);
        cx.simulate_mouse_up(to, gpui::MouseButton::Left, none);
        draw(cx);
        draw(cx);
    }

    fn type_comment(view: &gpui::Entity<DriveView>, text: &str, cx: &mut gpui::VisualTestContext) {
        let input = view.read_with(cx, |v, _| v.comments.composer.as_ref().expect("the composer is open").input.clone());
        input.update_in(cx, |s, window, cx| s.set_value(text.to_owned(), window, cx));
    }

    /// The daemon of a hosted share with one thread on `plans/a.md`.
    #[derive(Default)]
    struct Host(Mutex<Vec<(String, serde_json::Value)>>);

    impl crate::sessions::calls::SessionCalls for Host {
        fn risk(&self, _: &str) -> Result<crate::session_risk::Risk, String> {
            Err("not a session".to_owned())
        }

        fn lifecycle(&self, command: &str, params: serde_json::Value) -> Result<serde_json::Value, ktrlr_proto::RpcError> {
            self.0.lock().unwrap().push((command.to_owned(), params));
            let by = json!({ "kind": "guest", "guest": 1, "name": "Mia Lund" });
            Ok(match command {
                "share.threads" => json!({ "documents": [{ "document": "plans/a.md", "revision": 3, "to_send": 1, "threads": [
                    { "id": "k1", "revision": 3, "quote": "beta", "line": 3, "by": by, "comments": [{ "id": "c1", "by": by, "text": "Why beta?", "at": 1 }] }
                ] }] }),
                _ => json!({ "threads": 1 }),
            })
        }
    }

    fn hosted(id: &str, documents: bool) -> String {
        crate::daemon::apply_share_for_test(json!({ "id": id, "machine": "local", "session": "s-1", "agent": "claude", "state": "active", "documents": documents, "documents_project": LOCAL }));
        format!("local/{id}")
    }

    /// Guests never see the host's private drafts, and the host never writes one here by mistake.
    #[gpui::test]
    fn in_the_share_tab_the_reader_shows_the_guests_threads_and_not_the_private_drafts(cx: &mut gpui::TestAppContext) {
        let (shelf, view, cx) = commented(cx, "Alpha beta gamma\n", vec![remark("a", "Alpha", false)], vec![]);
        assert!(cx.debug_bounds("drive-comments").is_some());
        let (share, host) = (hosted("sh-drive-threads", true), Arc::new(Host::default()));
        view.update_in(cx, |v, window, cx| v.show_share_threads(&share, host.clone(), window, cx));
        draw(cx);
        draw(cx);
        assert!(cx.debug_bounds("share-thread-0").is_some());
        assert!(cx.debug_bounds("drive-comments").is_none() && cx.debug_bounds("drive-send-comments").is_none());
        let marked = view.read_with(cx, |v, cx| {
            let rendered = v.markdown.as_ref().unwrap().read(cx).rendered_text();
            v.comment_marks().0.into_iter().map(|at| rendered.as_str()[at].to_owned()).collect::<Vec<_>>()
        });
        assert_eq!(marked, ["beta"], "only the words of the thread");

        drag_over_text(cx);
        cx.simulate_keystrokes("c");
        draw(cx);
        assert!(cx.debug_bounds("share-thread-composer").is_some() && cx.debug_bounds("drive-composer").is_none());
        cx.simulate_input("Say why");
        let at = center_of(cx, "share-thread-save");
        cx.simulate_click(at, gpui::Modifiers::none());
        draw(cx);
        let (op, params) = host.0.lock().unwrap().iter().find(|(op, _)| op != "share.threads").cloned().expect("the comment was sent");
        assert_eq!((op.as_str(), &params["share"], &params["document"], &params["line"], &params["text"]), ("share.comment", &json!(share), &json!("plans/a.md"), &json!(1), &json!("Say why")));
        assert!(shelf.comment_calls.lock().unwrap().is_empty(), "no draft was made");
        assert!(view.read_with(cx, |v, _| v.commentable("drive.comment", LOCAL, None)).unwrap_err().contains("ktrl share comment"));
    }

    #[gpui::test]
    fn a_share_that_shows_another_project_or_has_ended_leaves_the_readers_own_comments(cx: &mut gpui::TestAppContext) {
        let (_, view, cx) = commented(cx, "# Plan\n\nAlpha beta\n", vec![remark("a", "Alpha", false)], vec![]);
        crate::daemon::apply_share_for_test(
            json!({ "id": "sh-drive-other", "machine": "local", "session": "s-1", "agent": "claude", "state": "active", "documents": true, "documents_project": "local/drive/a/other" }),
        );
        view.update_in(cx, |v, window, cx| v.show_share_threads("local/sh-drive-other", Arc::new(Host::default()), window, cx));
        draw(cx);
        assert!(cx.debug_bounds("share-threads").is_none() && cx.debug_bounds("drive-comments").is_some());
    }

    /// t-epxb6xua: the column was a fixed 300 px. Its left edge widens it while held; the drag
    /// ends without a release, so the test keeps no width in shared.json.
    #[gpui::test]
    fn dragging_the_comments_columns_edge_widens_it(cx: &mut gpui::TestAppContext) {
        let (_shelf, _view, cx) = commented(cx, "# Plan\n\nAlpha beta\n", vec![remark("a", "Alpha", false)], vec![]);
        let column = cx.debug_bounds("drive-comments").expect("the column is open").size.width;
        let edge = cx.debug_bounds("drive-comments-edge").expect("the column has a resize edge").center();
        cx.simulate_mouse_down(edge, gpui::MouseButton::Left, gpui::Modifiers::none());
        cx.simulate_event(gpui::MouseMoveEvent { position: gpui::point(edge.x - gpui::px(80.0), edge.y), modifiers: gpui::Modifiers::none(), pressed_button: Some(gpui::MouseButton::Left) });
        cx.run_until_parked();
        draw(cx);
        let wider = cx.debug_bounds("drive-comments").unwrap().size.width;
        assert!((wider - column - gpui::px(80.0)).abs() < gpui::px(1.0), "{column:?} -> {wider:?}");
    }

    #[gpui::test]
    fn a_selection_opens_the_composer_and_saves_its_quote_with_the_body_lines(cx: &mut gpui::TestAppContext) {
        let (shelf, view, cx) = commented(cx, "# Plan\n\nAlpha beta\ngamma delta\n", vec![], vec![]);
        let state = view.read_with(cx, |v, _| v.markdown.clone().expect("the reader has a text view"));
        state.update(cx, |s, cx| s.select_all(cx));
        view.update_in(cx, |v, window, cx| v.open_composer_here(window, cx));
        draw(cx);
        assert!(cx.debug_bounds("drive-composer").is_some() && cx.debug_bounds("drive-comments").is_none(), "the composer floats over the reader; the column waits for a comment");
        type_comment(&view, "Say why", cx);
        view.update_in(cx, |v, window, cx| v.save_comment(window, cx));
        cx.run_until_parked();
        assert_eq!(
            *shelf.comment_calls.lock().unwrap(),
            [r##"comment quote="# Plan\n\nAlpha beta\ngamma delta" lines=Some((1, 4)) text="Say why" id=None"##],
            "the header block in front of the body is not part of the quote or its lines"
        );
        view.read_with(cx, |v, _| assert!(v.comments.composer.is_none() && v.comments.data.draft.len() == 1, "the reply fills the column and closes the composer"));
        draw(cx);
        assert!(cx.debug_bounds("drive-comment-0").is_some());
    }

    #[gpui::test]
    fn c_without_a_selection_opens_nothing_and_delete_sends_the_id(cx: &mut gpui::TestAppContext) {
        let (shelf, view, cx) = commented(cx, "# Plan\n\nAlpha\n", vec![remark("local/rc-1", "Alpha", false)], vec![]);
        view.update_in(cx, |v, window, cx| v.open_composer_here(window, cx));
        view.read_with(cx, |v, _| assert!(v.comments.composer.is_none(), "feedback on the whole document goes through Send's note"));
        view.update_in(cx, |v, window, cx| v.delete_comment("local/rc-1".into(), window, cx));
        cx.run_until_parked();
        assert_eq!(shelf.comment_calls.lock().unwrap().last().map(String::as_str), Some("uncomment local/rc-1"));
    }

    /// t-f6t0ml6k: Edit opened the new-comment composer at the top of the column. It now turns the card's text into
    /// the editor where the card is; Esc and Cancel keep the text, Save sends the comment's id.
    #[gpui::test]
    fn edit_turns_the_cards_text_into_the_editor_in_place(cx: &mut gpui::TestAppContext) {
        let body = "# Plan\n\nalpha one\n\nbeta two\n";
        let (shelf, view, cx) = commented(cx, body, vec![remark("local/rc-1", "alpha one", false), remark("local/rc-2", "beta two", false)], vec![]);
        let card = cx.debug_bounds("drive-comment-1").expect("the second card");
        let at = center_of(cx, "drive-comment-edit-1");
        cx.simulate_click(at, gpui::Modifiers::none());
        draw(cx);
        let editor = cx.debug_bounds("drive-comment-editor-1").expect("the editor is in the card");
        assert_eq!(cx.debug_bounds("drive-comment-1").unwrap().origin, card.origin, "the card keeps its place");
        assert!(card.origin.y < editor.origin.y && editor.origin.y < cx.debug_bounds("drive-comment-1").unwrap().bottom(), "{editor:?} in {card:?}");
        assert!(cx.debug_bounds("drive-composer").is_none(), "no separate composer");
        view.read_with(cx, |v, cx| assert_eq!(v.comments.composer.as_ref().unwrap().input.read(cx).value().to_string(), "text of local/rc-2"));
        cx.simulate_keystrokes("escape");
        draw(cx);
        assert!(cx.debug_bounds("drive-comment-editor-1").is_none(), "Esc cancels");
        let at = center_of(cx, "drive-comment-edit-1");
        cx.simulate_click(at, gpui::Modifiers::none());
        draw(cx);
        let at = center_of(cx, "drive-comment-cancel");
        cx.simulate_click(at, gpui::Modifiers::none());
        draw(cx);
        assert!(cx.debug_bounds("drive-comment-editor-1").is_none(), "so does Cancel");
        let at = center_of(cx, "drive-comment-edit-1");
        cx.simulate_click(at, gpui::Modifiers::none());
        draw(cx);
        type_comment(&view, "Better words", cx);
        let at = center_of(cx, "drive-comment-save");
        cx.simulate_click(at, gpui::Modifiers::none());
        cx.run_until_parked();
        assert_eq!(*shelf.comment_calls.lock().unwrap(), [r#"comment quote="" lines=None text="Better words" id=Some("local/rc-2")"#]);
        view.read_with(cx, |v, _| assert!(v.comments.composer.is_none()));
    }

    #[gpui::test]
    fn a_refused_comment_keeps_the_composer_and_its_text_with_the_ops_words(cx: &mut gpui::TestAppContext) {
        let (shelf, view, cx) = commented(cx, "# Plan\n", vec![], vec![]);
        *shelf.write_error.lock().unwrap() = Some(WriteError { kind: ktrlr_proto::ErrorKind::Invalid, message: "the text changed since you selected it".into() });
        select_all(&view, cx);
        view.update_in(cx, |v, window, cx| v.open_composer_here(window, cx));
        type_comment(&view, "Keep me", cx);
        view.update_in(cx, |v, window, cx| v.save_comment(window, cx));
        cx.run_until_parked();
        view.read_with(cx, |v, cx| {
            let composer = v.comments.composer.as_ref().expect("still open");
            assert_eq!((composer.error.as_deref(), composer.saving, composer.input.read(cx).value().to_string()), (Some("the text changed since you selected it"), false, "Keep me".to_owned()));
        });
    }

    /// t-s2kdqdor: an HTML page takes comments through the comment script in it. The view never reads the page: it
    /// learns the selection and where the marks are from the script's messages, and sends it the marks to draw.
    #[gpui::test]
    fn an_html_page_s_selection_takes_a_comment_with_its_anchor_and_the_page_places_the_marks(cx: &mut gpui::TestAppContext) {
        use super::web::bridge::{PageMessage, PageSelection, Rect};
        testing::forget();
        let (shelf, view, _, cx) = shelved(cx, "plans/other.md", &["plans/other.md", "plans/page.html"]);
        *shelf.body.lock().unwrap() = Some("<section id=pricing><p>Pro plan $20</p></section>".into());
        *shelf.comments.lock().unwrap() =
            super::data::DocComments { draft: vec![remark("gone", "text the page lost", false), remark("whole", "", false)], sent: vec![], sent_reviews: 0, cloud: vec![] };
        view.update(cx, |v, _| v.web_factory = testing::factory);
        view.update_in(cx, |v, window, cx| v.read("plans/page.html".into(), window, cx));
        draw(cx);
        draw(cx);
        let (page, calls) = testing::made(|made| (made[0].page.clone(), made[0].calls.clone()));
        let shows = |calls: &std::cell::RefCell<Vec<String>>| calls.borrow().iter().filter(|c| c.starts_with("ktrlrComments.show(")).count();
        assert!(calls.borrow().last().is_some_and(|c| c.contains("text the page lost")), "the page is sent the marks: {:?}", calls.borrow());
        let sent = shows(&calls);
        draw(cx);
        assert_eq!(shows(&calls), sent, "a frame that changed nothing sends nothing");

        let selection = PageSelection {
            quote: "Pro plan".into(),
            prefix: "".into(),
            suffix: " $20".into(),
            selector: "#pricing > p".into(),
            tag: "p".into(),
            rect: Rect { x: 20.0, y: 30.0, w: 60.0, h: 16.0 },
            up: false,
        };
        page(PageMessage::Selection(Some(selection)));
        cx.run_until_parked();
        draw(cx);
        let pick = center_of(cx, "drive-comment-pick");
        cx.simulate_click(pick, gpui::Modifiers::none());
        type_comment(&view, "Say per seat", cx);
        view.update_in(cx, |v, window, cx| v.save_comment(window, cx));
        cx.run_until_parked();
        let saved = shelf.comments.lock().unwrap().draft.last().cloned().expect("saved");
        assert_eq!((saved.quote.as_str(), saved.lines), ("Pro plan", None));
        assert_eq!(saved.anchor, Some(super::data::PageAnchor { selector: "#pricing > p".into(), tag: "p".into(), prefix: "".into(), suffix: " $20".into() }));
        draw(cx);
        assert!(calls.borrow().last().is_some_and(|c| c.contains("#pricing > p")), "the new comment's mark goes to the page");

        page(PageMessage::Placed { placed: vec![(saved.id.clone(), 40.0)], outdated: vec!["gone".into()] });
        cx.run_until_parked();
        draw(cx);
        let order: Vec<String> = view.read_with(cx, |v, _| {
            let shown: Vec<&super::data::DocComment> = v.comments.shown().collect();
            super::comments::arrange_page(&shown, &v.comments.page).into_iter().map(|p| p.comment.id.clone()).collect()
        });
        assert_eq!(order, ["whole", saved.id.as_str(), "gone"]);
        assert!(cx.debug_bounds("drive-comments-outdated").is_some(), "what the page lost is listed as outdated");

        page(PageMessage::Mark(saved.id.clone()));
        cx.run_until_parked();
        draw(cx);
        assert_eq!(view.read_with(cx, |v, _| v.comments.active.clone()), Some(saved.id.clone()));
        let before = shows(&calls);
        page(PageMessage::Ready);
        cx.run_until_parked();
        draw(cx);
        assert_eq!(shows(&calls), before + 1, "a page that reloaded is sent its marks again");
    }

    /// Pinpoint: a click on an element of the page comments on that element, and `c` comments on the page's selection.
    #[gpui::test]
    fn an_html_page_s_pick_mode_comments_on_an_element_and_the_c_key_on_the_selection(cx: &mut gpui::TestAppContext) {
        use super::web::bridge::{PageElement, PageMessage, PageSelection, Rect};
        testing::forget();
        let (shelf, view, _, cx) = shelved(cx, "plans/other.md", &["plans/other.md", "plans/page.html"]);
        *shelf.body.lock().unwrap() = Some("<section id=pricing><p>Pro plan $20</p></section>".into());
        view.update(cx, |v, _| v.web_factory = testing::factory);
        view.update_in(cx, |v, window, cx| v.read("plans/page.html".into(), window, cx));
        draw(cx);
        draw(cx);
        let (page, calls) = testing::made(|made| (made[0].page.clone(), made[0].calls.clone()));
        let picks = |calls: &std::cell::RefCell<Vec<String>>| calls.borrow().iter().filter(|c| c.starts_with("ktrlrComments.pick(")).cloned().collect::<Vec<_>>();
        let picking = |cx: &mut gpui::VisualTestContext| view.read_with(cx, |v, _| v.comments.picking);

        let toggle = center_of(cx, "drive-pick-element");
        cx.simulate_click(toggle, gpui::Modifiers::none());
        assert_eq!(picks(&calls), ["ktrlrComments.pick(true)"]);
        assert!(picking(cx));
        page(PageMessage::PickEnd);
        cx.run_until_parked();
        assert!(!picking(cx), "Escape on the page turns the toggle off");

        let toggle = center_of(cx, "drive-pick-element");
        cx.simulate_click(toggle, gpui::Modifiers::none());
        assert!(picking(cx));
        page(PageMessage::Element(PageElement { quote: "Pro plan $20".into(), selector: "#pricing > p".into(), tag: "p".into(), rect: Rect { x: 20.0, y: 30.0, w: 200.0, h: 40.0 } }));
        cx.run_until_parked();
        draw(cx);
        assert!(!picking(cx), "a pick ends pick mode");
        assert!(view.read_with(cx, |v, _| v.comments.composer.is_some()), "the composer opens on the element");
        type_comment(&view, "Say per seat", cx);
        view.update_in(cx, |v, window, cx| v.save_comment(window, cx));
        cx.run_until_parked();
        let saved = shelf.comments.lock().unwrap().draft.last().cloned().expect("saved");
        assert_eq!(saved.anchor, Some(super::data::PageAnchor { selector: "#pricing > p".into(), tag: "p".into(), prefix: "".into(), suffix: "".into() }));
        assert_eq!(saved.quote, "Pro plan $20");

        let selection = PageSelection {
            quote: "Pro plan".into(),
            prefix: "".into(),
            suffix: " $20".into(),
            selector: "#pricing > p".into(),
            tag: "p".into(),
            rect: Rect { x: 20.0, y: 30.0, w: 60.0, h: 16.0 },
            up: false,
        };
        page(PageMessage::Selection(Some(selection)));
        cx.run_until_parked();
        draw(cx);
        page(PageMessage::CommentKey);
        cx.run_until_parked();
        draw(cx);
        assert!(view.read_with(cx, |v, _| v.comments.composer.is_some()), "the c key opens the composer");
        type_comment(&view, "Per seat", cx);
        view.update_in(cx, |v, window, cx| v.save_comment(window, cx));
        cx.run_until_parked();
        let by_key = shelf.comments.lock().unwrap().draft.last().cloned().expect("saved");
        assert_eq!((by_key.quote.as_str(), by_key.anchor.map(|a| a.suffix)), ("Pro plan", Some(" $20".into())), "it comments on the page's selection");

        let toggle = center_of(cx, "drive-pick-element");
        cx.simulate_click(toggle, gpui::Modifiers::none());
        assert!(picking(cx));
        view.update_in(cx, |v, window, cx| v.read("plans/other.md".into(), window, cx));
        draw(cx);
        assert!(!picking(cx), "another document starts without pick mode");
        assert!(cx.debug_bounds("drive-pick-element").is_none(), "only a page has the toggle");
    }

    #[gpui::test]
    fn the_column_lists_cards_in_document_order_and_collects_outdated_ones_under_a_label(cx: &mut gpui::TestAppContext) {
        let body = "# Plan\n\nalpha one\n\nbeta two\n\ngamma three\n";
        let (_, view, cx) = commented(
            cx,
            body,
            vec![remark("g", "gamma three", false), remark("x", "text that is gone", false), remark("a", "alpha one", false), remark("w", "", false)],
            vec![remark("b", "beta two", true)],
        );
        draw(cx);
        let order: Vec<String> = view.read_with(cx, |v, _| {
            let shown: Vec<&super::data::DocComment> = v.comments.shown().collect();
            super::comments::arrange(&shown, body).into_iter().map(|p| p.comment.id.clone()).collect()
        });
        assert_eq!(order, ["w", "a", "g", "x"], "the sent comment stays out while the history is off");
        let top = |cx: &mut gpui::VisualTestContext, selector: &'static str| cx.debug_bounds(selector).unwrap_or_else(|| panic!("nothing drawn as {selector}")).origin.y;
        let tops: Vec<_> = (0..4).map(|ix| top(cx, Box::leak(format!("drive-comment-{ix}").into_boxed_str()))).collect();
        assert!(tops.windows(2).all(|w| w[0] < w[1]), "cards run down the column in that order: {tops:?}");
        assert!(cx.debug_bounds("drive-comment-4").is_none());
        let label = top(cx, "drive-comments-outdated");
        assert!(tops[2] < label && label < tops[3], "the Outdated label sits between the last placed card and the first outdated one");
    }

    /// t-zq8md0ub: a sent review stayed in the column, faded. It leaves the reader now; the top bar's clock and the
    /// column's switch show the sent reviews again, read-only, under their own label.
    #[gpui::test]
    fn a_sent_review_leaves_the_reader_and_the_history_shows_it_read_only(cx: &mut gpui::TestAppContext) {
        let (_, view, _, cx) = sendable(cx, true);
        assert!(cx.debug_bounds("drive-comment-0").is_some(), "the draft shows");
        view.update_in(cx, |v, window, cx| v.send_comments_to(LOCAL.into(), "plans/a.md".into(), "s-1".into(), None, window, cx, |_, _, _, _| {}));
        cx.run_until_parked();
        draw(cx);
        view.read_with(cx, |v, _| {
            assert_eq!((v.comments.data.sent.len(), v.comments.data.sent_reviews), (1, 1), "the sent review is still read");
            assert!(!v.comments_visible() && v.comments.shown().next().is_none(), "but it is not shown");
        });
        assert!(cx.debug_bounds("drive-comments").is_none(), "no draft: the column goes");
        let clock = center_of(cx, "drive-sent-reviews");
        cx.simulate_click(clock, gpui::Modifiers::none());
        draw(cx);
        assert!(cx.debug_bounds("drive-comments-sent").is_some(), "the history shows under its label");
        assert!(cx.debug_bounds("drive-comment-0").is_some() && cx.debug_bounds("drive-comment-edit-0").is_none(), "read-only: no Edit");
        let history = center_of(cx, "drive-comments-history");
        assert!(history.y > cx.debug_bounds("drive-comment-0").unwrap().bottom(), "the switch sits at the column's foot");
        view.update(cx, |v, cx| v.toggle_history(cx));
        draw(cx);
        assert!(cx.debug_bounds("drive-comments").is_none(), "off again: the column goes");
        view.update_in(cx, |v, window, cx| v.read("plans/other.md".into(), window, cx));
        cx.run_until_parked();
        view.read_with(cx, |v, _| assert!(!v.comments.history, "each document opens with the history off"));
    }

    /// Ktrlr Cloud slice 9: threads people wrote in the web show under the draft, read-only, with each author and an
    /// agent's session name as its badge. A document with only cloud threads still opens the column.
    #[gpui::test]
    fn cloud_threads_show_under_the_draft_with_their_authors(cx: &mut gpui::TestAppContext) {
        let (shelf, view, _, cx) = sendable(cx, false);
        let post = |author: &str, agent: Option<&str>, text: &str| super::data::CloudPost { author: author.into(), agent: agent.map(Into::into), text: text.into(), deleted: false };
        let open = super::data::CloudThread {
            thread: "th-1".into(),
            quote: "alpha one".into(),
            lines: Some((3, 3)),
            resolved_by: None,
            outdated: false,
            comments: vec![post("bea", None, "Why alpha?"), post("Ada", Some("fix-dates"), "Renamed it.")],
        };
        let resolved = super::data::CloudThread { thread: "th-2".into(), resolved_by: Some("Ada".into()), comments: vec![post("bea", None, "Typo")], ..Default::default() };
        *shelf.comments.lock().unwrap() = super::data::DocComments { cloud: vec![open, resolved], ..Default::default() };
        view.update_in(cx, |v, window, cx| v.read("plans/other.md".into(), window, cx));
        cx.run_until_parked();
        view.update_in(cx, |v, window, cx| v.read("plans/a.md".into(), window, cx));
        cx.run_until_parked();
        draw(cx);
        draw(cx);
        assert!(cx.debug_bounds("drive-comments").is_some(), "cloud threads alone open the column");
        let label = cx.debug_bounds("drive-comments-cloud").expect("the threads sit under their own label");
        let first = cx.debug_bounds("drive-cloud-thread-0").unwrap();
        let second = cx.debug_bounds("drive-cloud-thread-1").unwrap();
        assert!(label.bottom() <= first.top() && first.bottom() < second.top(), "oldest first, under the label");
        view.read_with(cx, |v, _| assert!(v.comments.shown().next().is_none(), "they are not draft comments to edit or send"));
    }

    fn cloud_threads(cx: &mut gpui::TestAppContext) -> (Arc<Shelf>, gpui::Entity<DriveView>, &mut gpui::VisualTestContext) {
        let (shelf, view, _, cx) = sendable(cx, false);
        let post = |author: &str, text: &str| super::data::CloudPost { author: author.into(), agent: None, text: text.into(), deleted: false };
        let open = super::data::CloudThread { thread: "th-1".into(), quote: "alpha".into(), lines: Some((3, 3)), comments: vec![post("bea", "Why alpha?")], ..Default::default() };
        let resolved =
            super::data::CloudThread { thread: "th-2".into(), quote: "one".into(), lines: Some((3, 3)), resolved_by: Some("Ada".into()), comments: vec![post("bea", "Typo")], ..Default::default() };
        *shelf.comments.lock().unwrap() = super::data::DocComments { cloud: vec![open, resolved], ..Default::default() };
        view.update_in(cx, |v, window, cx| v.read("plans/other.md".into(), window, cx));
        cx.run_until_parked();
        view.update_in(cx, |v, window, cx| v.read("plans/a.md".into(), window, cx));
        cx.run_until_parked();
        draw(cx);
        draw(cx);
        (shelf, view, cx)
    }

    /// t-le6c0ic7: Reply on a cloud card turns the card into the editor, and saving posts through the hub's
    /// cloud.reply with the document as Drive names it, so the hub finds the copy on the document's machine.
    #[gpui::test]
    fn reply_on_a_cloud_card_posts_through_the_hub_and_closes_the_editor(cx: &mut gpui::TestAppContext) {
        let (shelf, view, cx) = cloud_threads(cx);
        let at = center_of(cx, "drive-cloud-reply-0");
        cx.simulate_click(at, gpui::Modifiers::none());
        draw(cx);
        assert!(cx.debug_bounds("drive-cloud-reply-editor-0").is_some(), "the card holds the editor");
        view.read_with(cx, |v, _| assert_eq!(v.comments.active, None, "Reply does not also scroll to the quote"));
        type_comment(&view, "Renamed it", cx);
        view.update_in(cx, |v, window, cx| v.save_comment(window, cx));
        cx.run_until_parked();
        assert_eq!(*shelf.comment_calls.lock().unwrap(), [format!("cloud_reply {LOCAL} plans/a.md th-1 \"Renamed it\"")]);
        view.read_with(cx, |v, _| {
            assert!(v.comments.composer.is_none(), "a posted reply closes the editor");
            assert_eq!(v.comments.data.cloud[0].comments.len(), 2, "the comments are read again after the post");
            assert!(v.comments.data.draft.is_empty(), "a reply is not a draft comment");
        });
    }

    #[gpui::test]
    fn a_refused_reply_keeps_the_editor_and_what_was_typed(cx: &mut gpui::TestAppContext) {
        let (shelf, view, cx) = cloud_threads(cx);
        view.update_in(cx, |v, window, cx| v.open_reply("th-1".into(), window, cx));
        type_comment(&view, "Renamed it", cx);
        *shelf.write_error.lock().unwrap() = Some(WriteError { kind: ktrlr_proto::ErrorKind::Unavailable, message: "the server did not answer".into() });
        view.update_in(cx, |v, window, cx| v.save_comment(window, cx));
        cx.run_until_parked();
        view.read_with(cx, |v, cx| {
            let composer = v.comments.composer.as_ref().expect("the editor stays open");
            assert_eq!(composer.error.as_deref(), Some("the server did not answer"));
            assert_eq!(composer.input.read(cx).value().to_string(), "Renamed it");
        });
    }

    #[gpui::test]
    fn resolve_and_reopen_go_through_the_hub_and_keep_the_card_in_place(cx: &mut gpui::TestAppContext) {
        let (shelf, view, cx) = cloud_threads(cx);
        let before = cx.debug_bounds("drive-cloud-thread-0").unwrap();
        let at = center_of(cx, "drive-cloud-resolve-0");
        cx.simulate_click(at, gpui::Modifiers::none());
        cx.run_until_parked();
        let at = center_of(cx, "drive-cloud-resolve-1");
        cx.simulate_click(at, gpui::Modifiers::none());
        cx.run_until_parked();
        assert_eq!(
            *shelf.comment_calls.lock().unwrap(),
            [format!("cloud_resolve {LOCAL} plans/a.md th-1 reopen=false"), format!("cloud_resolve {LOCAL} plans/a.md th-2 reopen=true")],
            "a resolved thread's link reopens it"
        );
        draw(cx);
        view.read_with(cx, |v, _| {
            assert_eq!(v.comments.data.cloud.iter().map(|t| t.resolved_by.is_some()).collect::<Vec<_>>(), [true, false]);
            assert!(v.comments.resolving.is_empty());
            assert_eq!(v.comments.active, None, "the links do not also scroll to the quote");
        });
        assert_eq!(cx.debug_bounds("drive-cloud-thread-0").unwrap().origin, before.origin, "resolving does not move the card");
    }

    /// An open thread marks its quote in the reader as a draft comment does; a resolved one only once its card is clicked.
    #[gpui::test]
    fn an_open_threads_quote_is_marked_and_a_resolved_one_only_when_picked(cx: &mut gpui::TestAppContext) {
        let (_, view, cx) = cloud_threads(cx);
        let marked = |view: &gpui::Entity<DriveView>, cx: &mut gpui::VisualTestContext| view.read_with(cx, |v, _| v.comment_marks().0.len());
        assert_eq!(marked(&view, cx), 1, "only the open thread's quote");
        view.update_in(cx, |v, _, cx| v.go_to_thread("th-2", cx));
        assert_eq!(marked(&view, cx), 2, "the clicked resolved thread shows where it was");
        view.read_with(cx, |v, _| assert_eq!(v.comments.active.as_deref(), Some("th-2")));
    }

    #[gpui::test]
    fn the_history_button_is_faded_in_place_without_a_sent_review(cx: &mut gpui::TestAppContext) {
        let (_, view, _, cx) = sendable(cx, true);
        let before = cx.debug_bounds("drive-sent-reviews").expect("the clock keeps its place");
        cx.simulate_click(before.center(), gpui::Modifiers::none());
        draw(cx);
        view.read_with(cx, |v, _| assert!(!v.comments.history, "nothing to show, so the click does nothing"));
    }

    /// t-zq8md0ub: only single draft comments could be deleted. Clear asks the window to confirm, then discards the whole draft.
    #[gpui::test]
    fn clear_asks_the_window_then_discards_the_whole_draft(cx: &mut gpui::TestAppContext) {
        let (shelf, view, events, cx) = sendable(cx, true);
        let clear = center_of(cx, "drive-comments-clear");
        cx.simulate_click(clear, gpui::Modifiers::none());
        let asked = events.borrow().iter().find_map(|e| match e {
            super::DriveEvent::Run { name, args } => Some((*name, args.clone())),
            _ => None,
        });
        assert_eq!(asked, Some(("drive.discard_comments", json!({ "project": LOCAL, "path": "plans/a.md" }))), "the confirm is the window's");
        assert!(shelf.comment_calls.lock().unwrap().is_empty(), "nothing is discarded before the confirm");
        let reply: Rc<std::cell::RefCell<Option<Result<serde_json::Value, String>>>> = Rc::default();
        let into = reply.clone();
        view.update_in(cx, |v, window, cx| v.discard_comments_command(LOCAL.into(), None, Box::new(move |r| *into.borrow_mut() = Some(r)), false, window, cx));
        cx.run_until_parked();
        draw(cx);
        assert_eq!(reply.borrow().clone(), Some(Ok(json!({ "project": LOCAL, "path": "plans/a.md", "discarded": 1 }))));
        assert_eq!(shelf.comment_calls.lock().unwrap().as_slice(), ["discard_comments"]);
        view.read_with(cx, |v, _| assert!(v.comments.data.draft.is_empty() && !v.comments_visible()));
        let again: Rc<std::cell::RefCell<Option<Result<serde_json::Value, String>>>> = Rc::default();
        let into = again.clone();
        view.update_in(cx, |v, window, cx| v.discard_comments_command(LOCAL.into(), None, Box::new(move |r| *into.borrow_mut() = Some(r)), false, window, cx));
        assert_eq!(again.borrow().clone(), Some(Err("drive.discard_comments needs comments: the draft has none".to_owned())));
    }

    /// t-f6t0ml6k: the bar had a "N comments" pill that hid the column and a Comment button that read as "comment on
    /// the whole document". Only Send is left, and the column opens when comments arrive.
    #[gpui::test]
    fn the_bar_has_send_but_no_count_pill_or_whole_document_comment_and_the_column_opens_with_comments(cx: &mut gpui::TestAppContext) {
        let (shelf, view, cx) = commented(cx, "# Plan\n\nalpha one\n", vec![], vec![]);
        assert!(cx.debug_bounds("drive-comments-chip").is_none() && cx.debug_bounds("drive-comment-button").is_none());
        assert!(cx.debug_bounds("drive-send-comments").is_some(), "Send stays in the bar, faded");
        assert!(cx.debug_bounds("drive-comments").is_none(), "no comments: no column");
        let before = cx.debug_bounds("drive-send-comments").unwrap();
        *shelf.comments.lock().unwrap() = super::data::DocComments { draft: vec![remark("a", "alpha one", false), remark("b", "alpha one", false)], sent: vec![], sent_reviews: 0, cloud: vec![] };
        crate::daemon::count_drive_comment_change_for_test(LOCAL, "plans/a.md");
        view.update_in(cx, |v, window, cx| v.changed(window, cx));
        draw(cx);
        assert!(cx.debug_bounds("drive-comments").is_some(), "a drive.comments_changed for the shown document reads them again");
        assert_eq!(cx.debug_bounds("drive-send-comments").unwrap().origin.y, before.origin.y);
    }

    #[gpui::test]
    fn a_failed_comment_read_tries_again_on_the_next_news(cx: &mut gpui::TestAppContext) {
        let (shelf, view, cx) = commented(cx, "# Plan\n", vec![], vec![]);
        shelf.comments_fail.store(true, std::sync::atomic::Ordering::Relaxed);
        // The daemon's counts are shared by every test, so this one reads a document no other test counts.
        view.update_in(cx, |v, window, cx| v.read("plans/retry.md".into(), window, cx));
        cx.run_until_parked();
        view.read_with(cx, |v, _| assert!(v.comments.failed));
        *shelf.comments.lock().unwrap() = super::data::DocComments { draft: vec![remark("a", "", false)], sent: vec![], sent_reviews: 0, cloud: vec![] };
        shelf.comments_fail.store(false, std::sync::atomic::Ordering::Relaxed);
        let before = shelf.comment_reads.load(std::sync::atomic::Ordering::Relaxed);
        view.update_in(cx, |v, window, cx| {
            v.comments_event(window, cx);
            v.comments_event(window, cx);
        });
        cx.run_until_parked();
        view.read_with(cx, |v, _| assert_eq!((v.comments.data.draft.len(), v.comments.failed), (1, false), "no comment changed, but the failed read tried again"));
        assert_eq!(shelf.comment_reads.load(std::sync::atomic::Ordering::Relaxed) - before, 1, "news while the retry runs does not ask again");
    }

    #[gpui::test]
    fn a_comment_event_for_another_document_reads_nothing(cx: &mut gpui::TestAppContext) {
        let (shelf, view, cx) = commented(cx, "# Plan\n", vec![], vec![]);
        // The daemon's counts are shared by every test, so this one reads a document no other test counts.
        view.update_in(cx, |v, window, cx| v.read("plans/quiet.md".into(), window, cx));
        cx.run_until_parked();
        *shelf.comments.lock().unwrap() = super::data::DocComments { draft: vec![remark("a", "", false)], sent: vec![], sent_reviews: 0, cloud: vec![] };
        crate::daemon::count_drive_comment_change_for_test(LOCAL, "plans/elsewhere.md");
        // `changed` also reads again for counts other tests bump, so the event's own check is called.
        view.update_in(cx, |v, window, cx| v.comments_event(window, cx));
        cx.run_until_parked();
        view.read_with(cx, |v, _| assert!(v.comments.data.draft.is_empty()));
    }

    #[gpui::test]
    fn commented_quotes_and_search_words_are_painted_together_and_each_survives_the_other_going(cx: &mut gpui::TestAppContext) {
        let (shelf, view, _, cx) = shelved(cx, "plans/a.md", &["plans/a.md", "plans/b.md"]);
        *shelf.body.lock().unwrap() = Some("The Rollout plan and the **launch** notes\n".into());
        *shelf.comments.lock().unwrap() = super::data::DocComments { draft: vec![remark("a", "**launch**", false), remark("gone", "not in it", false)], sent: vec![], sent_reviews: 0, cloud: vec![] };
        *shelf.hits.lock().unwrap() = vec![hit("plans/b.md", "Rollout", &[(0, 7)])];
        type_query(&view, "rollout", cx);
        settle_debounce(cx);
        cx.simulate_keystrokes("enter");
        cx.run_until_parked();
        draw(cx);
        draw(cx);
        let (marks, finds) = view.read_with(cx, |v, _| v.comment_marks());
        assert_eq!((marks.len(), finds.len()), (1, 1), "one commented quote (the outdated one has no mark) and the searched word");
        assert_eq!(view.read_with(cx, |v, _| v.painted()).map(|p| p.len()), Some(1));
        view.update_in(cx, |v, window, cx| v.clear_search(window, cx));
        draw(cx);
        let (marks, finds) = view.read_with(cx, |v, _| v.comment_marks());
        assert_eq!((marks.len(), finds.len()), (1, 0), "clearing the search leaves the comment marks");
    }

    #[gpui::test]
    fn a_document_that_is_not_markdown_keeps_the_controls_faded_and_comments_nothing(cx: &mut gpui::TestAppContext) {
        cx.update(ktrlr_shell::init);
        let fake = Arc::new(Fake { entries: Mutex::new(vec![entry("src/main.rs", Kind::Other)]), body: Mutex::new("fn main() {}\n".into()), modified: Mutex::new(String::new()) });
        let backend: Arc<dyn Backend> = fake;
        let (view, cx) = cx.add_window_view(|window, cx| DriveView::new(backend, &json!({ "project": "local/drive/hay-kot/ktrlr", "path": "src/main.rs" }), window, cx));
        cx.run_until_parked();
        draw(cx);
        assert!(cx.debug_bounds("drive-send-comments").is_some(), "Send stays in the bar");
        let at = center_of(cx, "drive-send-comments");
        cx.simulate_click(at, gpui::Modifiers::none());
        view.update_in(cx, |v, window, cx| v.open_composer_here(window, cx));
        view.read_with(cx, |v, _| assert!(v.comments.composer.is_none() && !v.comments_visible()));
    }

    #[gpui::test]
    fn c_comments_on_the_selection_only_while_the_reader_has_the_keyboard(cx: &mut gpui::TestAppContext) {
        let (_, view, cx) = commented(cx, "# Plan\n\nalpha one\n", vec![], vec![]);
        let focus = view.read_with(cx, |v, _| v.focus.clone());
        cx.update(|window, cx| focus.focus(window, cx));
        select_all(&view, cx);
        cx.simulate_keystrokes("c");
        view.read_with(cx, |v, _| assert!(v.comments.composer.is_some(), "c opens the composer"));
        cx.simulate_keystrokes("c");
        view.read_with(cx, |v, cx| assert_eq!(v.comments.composer.as_ref().unwrap().input.read(cx).value().to_string(), "c", "typed in the composer, it is text"));
        cx.simulate_keystrokes("escape");
        view.read_with(cx, |v, _| assert!(v.comments.composer.is_none(), "Esc cancels"));
        view.update_in(cx, |v, window, cx| v.open_picker(window, cx));
        cx.simulate_keystrokes("c");
        view.read_with(cx, |v, _| assert!(v.comments.composer.is_none(), "with the picker open the key is for the picker"));
    }

    #[gpui::test]
    fn the_comment_command_comments_on_the_quote_or_the_selection_and_a_person_without_text_is_asked(cx: &mut gpui::TestAppContext) {
        let (shelf, view, cx) = commented(cx, "# Plan\n\nalpha one\nbeta\n", vec![], vec![]);
        let answers: Rc<std::cell::RefCell<Vec<Result<serde_json::Value, String>>>> = Rc::default();
        let call = |cx: &mut gpui::VisualTestContext, project: &str, path: Option<&str>, text: Option<&str>, quote: Option<&str>, person: bool| {
            let log = answers.clone();
            let (project, path, text, quote) = (project.to_owned(), path.map(str::to_owned), text.map(str::to_owned), quote.map(str::to_owned));
            view.update_in(cx, |v, window, cx| v.comment_command(project, path, text, quote, person, Box::new(move |r| log.borrow_mut().push(r)), false, window, cx));
            cx.run_until_parked();
            answers.borrow().last().cloned().expect("an answer")
        };
        let reply = call(cx, LOCAL, None, Some("Why?"), Some("beta"), false).unwrap();
        assert_eq!(reply["comments"][0]["quote"], "beta");
        assert_eq!(shelf.comment_calls.lock().unwrap()[0], r#"comment quote="beta" lines=None text="Why?" id=None"#, "a quote given: the daemon finds its lines");
        call(cx, LOCAL, None, Some("All of it"), None, false).unwrap();
        assert_eq!(shelf.comment_calls.lock().unwrap()[1], r#"comment quote="" lines=None text="All of it" id=None"#, "no quote and no selection: the whole document");
        assert_eq!(call(cx, LOCAL, None, None, None, false), Err("drive.comment needs text: the comment".to_owned()));
        assert_eq!(call(cx, LOCAL, Some("plans/b.md"), Some("x"), None, false), Err("drive.comment comments on the open document, plans/a.md: open the other one first".to_owned()));
        assert_eq!(call(cx, "box/drive/shared", None, Some("x"), None, false), Err(format!("the pane shows {LOCAL}, not box/drive/shared")));
        assert_eq!(call(cx, LOCAL, None, None, None, true), Ok(json!({ "asked": "text" })));
        view.read_with(cx, |v, _| assert!(v.comments.composer.is_some()));
    }

    fn toasts(events: &Events) -> Vec<serde_json::Value> {
        events
            .borrow()
            .iter()
            .filter_map(|e| match e {
                super::DriveEvent::Toast(v) => Some(v.clone()),
                _ => None,
            })
            .collect()
    }

    /// A reader with one draft comment and three agents, one of them on another machine.
    fn sendable<'a>(cx: &'a mut gpui::TestAppContext, draft: bool) -> (Arc<Shelf>, gpui::Entity<DriveView>, Events, &'a mut gpui::VisualTestContext) {
        let (shelf, view, events, cx) = shelved(cx, "plans/other.md", &["plans/a.md", "plans/other.md"]);
        *shelf.body.lock().unwrap() = Some("# Plan\n\nalpha one\n".into());
        if draft {
            *shelf.comments.lock().unwrap() = super::data::DocComments { draft: vec![remark("local/rc-1", "alpha one", false)], sent: vec![], sent_reviews: 0, cloud: vec![] };
        }
        running(&view, vec![agent("s-1", "build", "local", "", "working"), agent("s-2", "stuck", "local", "", "blocked"), agent("box/s-3", "far", "box", "", "idle")], true, cx);
        view.update_in(cx, |v, window, cx| v.read("plans/a.md".into(), window, cx));
        draw(cx);
        draw(cx);
        (shelf, view, events, cx)
    }

    #[gpui::test]
    fn send_is_faded_without_a_draft_and_the_key_does_nothing(cx: &mut gpui::TestAppContext) {
        let (shelf, view, _, cx) = sendable(cx, false);
        let at = center_of(cx, "drive-send-comments");
        cx.simulate_click(at, gpui::Modifiers::none());
        view.read_with(cx, |v, _| assert!(v.dialog.is_none(), "no comments, no dialog"));
        let focus = view.read_with(cx, |v, _| v.focus.clone());
        cx.update(|window, cx| focus.focus(window, cx));
        cx.simulate_keystrokes("secondary-enter");
        view.read_with(cx, |v, _| assert!(v.dialog.is_none()));
        assert!(shelf.comment_calls.lock().unwrap().is_empty());
    }

    #[gpui::test]
    fn the_send_dialog_enables_another_machines_idle_session_and_picking_it_sends_the_draft_there(cx: &mut gpui::TestAppContext) {
        let (shelf, view, events, cx) = sendable(cx, true);
        let focus = view.read_with(cx, |v, _| v.focus.clone());
        cx.update(|window, cx| focus.focus(window, cx));
        cx.simulate_keystrokes("secondary-enter");
        let dialog = send_dialog(&view, cx);
        dialog.read_with(cx, |d, _| {
            let rows: Vec<_> = d.choices_for_test().iter().map(|c| (c.id.as_str(), c.disabled.as_deref())).collect();
            assert_eq!(rows, [("s-1", None), ("box/s-3", None), ("s-2", Some("Waiting on a prompt"))], "no row is faded for its machine; a blocked agent still is");
            assert_eq!(d.title_for_test(), "Send comments on a.md");
        });
        draw(cx);
        let position = center_of(cx, "drive-send-row-box/s-3");
        let modifiers = gpui::Modifiers::none();
        cx.simulate_event(gpui::MouseDownEvent { button: gpui::MouseButton::Left, position, modifiers, click_count: 2, first_mouse: false });
        cx.simulate_event(gpui::MouseUpEvent { button: gpui::MouseButton::Left, position, modifiers, click_count: 2 });
        cx.run_until_parked();
        assert_eq!(shelf.comment_calls.lock().unwrap().as_slice(), [format!("send_comments {LOCAL} plans/a.md box/s-3 note=None")]);
        view.read_with(cx, |v, _| assert!(v.dialog.is_none() && v.comments.data.draft.is_empty() && v.comments.data.sent.len() == 1, "the column reads the sent draft again"));
        assert!(events.borrow().iter().any(|e| matches!(e, super::DriveEvent::Notice { title, error: false, .. } if title == "Sent 1 comment to far")));
    }

    #[gpui::test]
    fn a_send_that_could_not_type_raises_a_toast_that_copies_the_text(cx: &mut gpui::TestAppContext) {
        let (shelf, view, events, cx) = sendable(cx, true);
        *shelf.send_error.lock().unwrap() = Some(super::data::SendCommentsError { message: "the agent is gone".into(), text: Some("# Document Feedback".into()) });
        view.update_in(cx, |v, window, cx| v.open_send_comments(window, cx));
        cx.simulate_keystrokes("enter");
        cx.run_until_parked();
        let toast = toasts(&events).pop().expect("a toast");
        assert_eq!(toast["title"], "Couldn't send the comments");
        assert_eq!(toast["body"], "the agent is gone");
        assert_eq!(toast["actions"][0], json!({ "label": "Copy comments", "name": "app.copy", "args": { "text": "# Document Feedback" } }));
        view.read_with(cx, |v, _| assert!(v.dialog.is_none() && v.comments.data.draft.len() == 1, "the draft stays"));
        *shelf.send_error.lock().unwrap() = Some(super::data::SendCommentsError { message: "nothing".into(), text: None });
        view.update_in(cx, |v, window, cx| v.open_send_comments(window, cx));
        cx.simulate_keystrokes("enter");
        cx.run_until_parked();
        assert!(events.borrow().iter().any(|e| matches!(e, super::DriveEvent::Notice { title, body, error: true } if title == "Couldn't send the comments" && body == "nothing")));
    }

    #[gpui::test]
    fn the_send_comments_command_with_a_session_sends_without_a_dialog_and_a_person_without_one_is_asked(cx: &mut gpui::TestAppContext) {
        let (shelf, view, _, cx) = sendable(cx, true);
        let answers: Rc<std::cell::RefCell<Vec<Result<serde_json::Value, String>>>> = Rc::default();
        let call = |cx: &mut gpui::VisualTestContext, session: Option<&str>, person: bool| {
            let log = answers.clone();
            let session = session.map(str::to_owned);
            view.update_in(cx, |v, window, cx| v.send_comments_command(LOCAL.to_owned(), None, session, None, person, Box::new(move |r| log.borrow_mut().push(r)), false, window, cx));
            cx.run_until_parked();
            answers.borrow().last().cloned().expect("an answer")
        };
        assert_eq!(call(cx, None, false), Err("drive.send_comments needs session: the agent to send to".to_owned()));
        assert_eq!(call(cx, None, true), Ok(json!({ "asked": "session" })));
        view.read_with(cx, |v, _| assert!(v.dialog.is_some()));
        view.update_in(cx, |v, window, cx| v.close_dialog(window, cx));
        assert_eq!(call(cx, Some("box/s-3"), false), Ok(json!({ "project": LOCAL, "path": "plans/a.md", "session": "box/s-3", "sent": 1 })));
        view.read_with(cx, |v, _| assert!(v.dialog.is_none()));
        assert_eq!(shelf.comment_calls.lock().unwrap().as_slice(), [format!("send_comments {LOCAL} plans/a.md box/s-3 note=None")]);
        assert_eq!(call(cx, Some("box/s-3"), false), Err("drive.send_comments needs comments: the draft has none".to_owned()));
    }

    /// t-f6t0ml6k: selecting text showed nothing; the comment had to start from a toolbar button. A settled selection
    /// now gets a Comment button at its end, and its click comments on that text and those lines.
    #[gpui::test]
    fn a_selection_shows_a_comment_button_at_its_end_that_comments_on_it(cx: &mut gpui::TestAppContext) {
        let body = "Alpha beta gamma delta epsilon zeta eta theta iota kappa lambda mu nu xi omicron pi rho sigma tau upsilon phi chi psi omega\n";
        let (shelf, view, cx) = commented(cx, body, vec![], vec![]);
        assert!(cx.debug_bounds("drive-comment-pick").is_none(), "nothing selected, no button");
        drag_over_text(cx);
        let selected = view.read_with(cx, |v, cx| v.selection(cx)).expect("the drag selects some of the body");
        assert!(selected.quote.starts_with("Alpha beta") && selected.quote.len() < body.len() - 1, "a drag over part of the text: {selected:?}");
        let button = cx.debug_bounds("drive-comment-pick").expect("the Comment button floats at the selection");
        let reader = cx.debug_bounds("drive-reader").unwrap();
        assert!(reader.contains(&button.origin), "{button:?} in the reader {reader:?}");
        cx.simulate_click(button.center(), gpui::Modifiers::none());
        draw(cx);
        assert!(cx.debug_bounds("drive-comment-pick").is_none(), "the composer takes over");
        assert!(cx.debug_bounds("drive-composer").is_some());
        view.read_with(cx, |v, _| {
            let composer = v.comments.composer.as_ref().expect("the click opens the composer");
            assert_eq!((composer.quote_for_test(), composer.lines_for_test()), (selected.quote.as_str(), Some(selected.lines)), "on the selection, not the whole document");
        });
        type_comment(&view, "Why", cx);
        let at = center_of(cx, "drive-comment-save");
        cx.simulate_click(at, gpui::Modifiers::none());
        cx.run_until_parked();
        assert!(shelf.comment_calls.lock().unwrap()[0].contains(&format!("lines=Some({:?})", selected.lines)));
    }

    fn drag_in_reader(cx: &mut gpui::VisualTestContext, from_y: f32, to_y: f32) -> gpui::Point<gpui::Pixels> {
        let reader = cx.debug_bounds("drive-reader").expect("the reader is drawn");
        let at = |x: f32, y: f32| reader.origin + gpui::point(reader.size.width * 0.5 + gpui::px(x), gpui::px(y));
        let (from, to) = (at(-300.0, from_y), at(-100.0, to_y));
        let none = gpui::Modifiers::none();
        cx.simulate_mouse_move(from, None, none);
        cx.simulate_mouse_down(from, gpui::MouseButton::Left, none);
        draw(cx);
        cx.simulate_mouse_move(to, gpui::MouseButton::Left, none);
        draw(cx);
        cx.simulate_mouse_up(to, gpui::MouseButton::Left, none);
        draw(cx);
        draw(cx);
        to
    }

    /// t-bycpqdbd: the Comment button sat on the text it comments on. It goes below the line a downward drag ends on
    /// and above the line an upward drag ends on, so it covers no selected text; the composer opens on the same side.
    #[gpui::test]
    fn the_comment_button_and_composer_sit_off_the_selection_on_the_side_it_does_not_cover(cx: &mut gpui::TestAppContext) {
        let line = "Alpha beta gamma delta epsilon zeta eta theta iota kappa lambda mu nu xi omicron pi rho sigma tau upsilon";
        let body = format!("{line}\n\n").repeat(10);
        let (_, view, cx) = commented(cx, &body, vec![], vec![]);
        let end = drag_in_reader(cx, 100.0, 170.0);
        assert!(view.read_with(cx, |v, cx| v.selection(cx)).is_some(), "the drag selects");
        let button = cx.debug_bounds("drive-comment-pick").expect("the Comment button shows");
        assert!(button.top() > end.y + gpui::px(10.0), "below the line a downward drag ends on: {button:?}, release {end:?}");
        cx.simulate_click(button.center(), gpui::Modifiers::none());
        draw(cx);
        let composer = cx.debug_bounds("drive-composer").expect("the composer opens");
        assert!(composer.top() > end.y + gpui::px(10.0), "the composer opens below too: {composer:?}");
        cx.simulate_keystrokes("escape");
        draw(cx);

        // Low enough in the reader for the composer to fit above the release.
        let end = drag_in_reader(cx, 340.0, 270.0);
        assert!(view.read_with(cx, |v, cx| v.selection(cx)).is_some(), "the drag selects");
        let button = cx.debug_bounds("drive-comment-pick").expect("the Comment button shows");
        assert!(button.bottom() < end.y - gpui::px(10.0), "above the line an upward drag ends on: {button:?}, release {end:?}");
        cx.simulate_click(button.center(), gpui::Modifiers::none());
        draw(cx);
        let composer = cx.debug_bounds("drive-composer").expect("the composer opens");
        assert!(composer.bottom() < end.y - gpui::px(10.0), "the composer opens above too: {composer:?}");
    }

    /// t-vkxsx46v: a drag released past the reader, over the comments column, showed no Comment button: the button
    /// was hidden when the release point was outside the reader. It now stays in the reader, nearest the release.
    #[gpui::test]
    fn a_drag_released_over_the_comments_column_still_shows_the_comment_button_in_the_reader(cx: &mut gpui::TestAppContext) {
        let body = "Alpha beta gamma delta epsilon zeta eta theta iota kappa lambda mu nu xi omicron pi rho sigma\n\nSecond paragraph\n";
        let (_, view, cx) = commented(cx, body, vec![remark("a", "Second paragraph", false)], vec![]);
        let reader = cx.debug_bounds("drive-reader").unwrap();
        let column = cx.debug_bounds("drive-comments").expect("the column is open");
        let line = first_line_y(cx);
        let from = gpui::point(reader.center().x - gpui::px(300.0), line);
        let to = gpui::point(column.origin.x + gpui::px(40.0), line);
        let none = gpui::Modifiers::none();
        cx.simulate_mouse_move(from, None, none);
        cx.simulate_mouse_down(from, gpui::MouseButton::Left, none);
        draw(cx);
        cx.simulate_mouse_move(to, gpui::MouseButton::Left, none);
        draw(cx);
        cx.simulate_mouse_up(to, gpui::MouseButton::Left, none);
        draw(cx);
        draw(cx);
        let selected = view.read_with(cx, |v, cx| v.selection(cx)).expect("the drag selects to the end of the line");
        assert!(selected.quote.len() > 20 && selected.lines == (1, 1), "the rest of the first line: {selected:?}");
        let button = cx.debug_bounds("drive-comment-pick").expect("the Comment button shows");
        assert!(button.right() <= reader.right() && button.origin.x >= reader.origin.x, "{button:?} stays in the reader {reader:?}");
    }

    /// t-vkxsx46v: the composer opened in the comments column. It now floats by the selection, as Hive's does, and its
    /// header drags it; Esc closes it, and a saved comment's card goes to the column.
    #[gpui::test]
    fn the_composer_floats_by_the_selection_and_its_header_drags_it(cx: &mut gpui::TestAppContext) {
        let body = "Alpha beta gamma delta epsilon zeta eta theta iota kappa lambda mu nu xi omicron pi rho sigma tau upsilon\n";
        let (shelf, view, cx) = commented(cx, body, vec![], vec![]);
        drag_over_text(cx);
        let button = cx.debug_bounds("drive-comment-pick").expect("the Comment button");
        cx.simulate_click(button.center(), gpui::Modifiers::none());
        draw(cx);
        let composer = cx.debug_bounds("drive-composer").expect("the composer floats");
        assert!(cx.debug_bounds("drive-comments").is_none(), "not in a column");
        assert!((composer.origin.y - button.origin.y).abs() < gpui::px(80.0) && (composer.origin.x - button.origin.x).abs() < gpui::px(40.0), "{composer:?} by the button {button:?}");
        let grip = cx.debug_bounds("drive-composer-grip").unwrap().center();
        let none = gpui::Modifiers::none();
        cx.simulate_mouse_down(grip, gpui::MouseButton::Left, none);
        draw(cx);
        cx.simulate_mouse_move(grip + gpui::point(gpui::px(-120.0), gpui::px(90.0)), gpui::MouseButton::Left, none);
        draw(cx);
        cx.simulate_mouse_up(grip + gpui::point(gpui::px(-120.0), gpui::px(90.0)), gpui::MouseButton::Left, none);
        draw(cx);
        let moved = cx.debug_bounds("drive-composer").unwrap();
        assert!(
            (moved.origin.x - composer.origin.x + gpui::px(120.0)).abs() < gpui::px(1.0) && (moved.origin.y - composer.origin.y - gpui::px(90.0)).abs() < gpui::px(1.0),
            "{composer:?} -> {moved:?}"
        );
        type_comment(&view, "Why", cx);
        let save = cx.debug_bounds("drive-comment-save").unwrap().center();
        cx.simulate_click(save, none);
        cx.run_until_parked();
        draw(cx);
        assert!(cx.debug_bounds("drive-composer").is_none());
        assert!(cx.debug_bounds("drive-comment-0").is_some(), "the saved comment's card is in the column");
        assert_eq!(shelf.comment_calls.lock().unwrap().len(), 1);
    }

    /// t-vkxsx46v: a long quote filled the card. The card shows its lines and one line of the quote, and a click on it
    /// scrolls the reader to the text and marks that comment as the active one.
    #[gpui::test]
    fn a_card_shows_one_line_of_its_quote_and_a_click_scrolls_the_reader_to_its_text(cx: &mut gpui::TestAppContext) {
        let filler: String = (0..120).map(|i| format!("Filler paragraph number {i} with a few words.\n\n")).collect();
        let quote = "The end part, a long quote\nthat runs over\nseveral lines of text";
        let body = format!("# Plan\n\n{filler}{quote}\n");
        let (_, view, cx) = commented(cx, &body, vec![remark("far", quote, false)], vec![]);
        let excerpt = cx.debug_bounds("drive-comment-quote-0").expect("an excerpt of the quote");
        assert!(excerpt.size.height < gpui::px(20.0), "one line: {excerpt:?}");
        let offset = |cx: &mut gpui::VisualTestContext| view.read_with(cx, |v, cx| v.markdown.as_ref().unwrap().read(cx).list_state().scroll_px_offset_for_scrollbar().y);
        let before = offset(cx);
        let card = cx.debug_bounds("drive-comment-0").unwrap();
        cx.simulate_click(card.origin + gpui::point(card.size.width * 0.5, gpui::px(10.0)), gpui::Modifiers::none());
        for _ in 0..4 {
            cx.run_until_parked();
            draw(cx);
        }
        view.read_with(cx, |v, _| assert_eq!(v.comments.active.as_deref(), Some("far")));
        assert!(offset(cx) != before, "the reader scrolled from {before:?}");
    }

    /// t-rqld3w66: wikilinks showed as bracket text. They draw as links without their brackets, the daemon
    /// says where each one points, and following one opens that document in the view.
    #[gpui::test]
    fn wikilinks_and_relative_links_resolve_through_the_daemon_and_open_their_document(cx: &mut gpui::TestAppContext) {
        let body = "# Plan\n\nSee [[b]], [[gone|the old plan]] and [the B doc](b.md).\n";
        let (_, view, cx) = commented(cx, body, vec![], vec![]);
        draw(cx);
        let state = view.read_with(cx, |v, _| v.markdown.clone().expect("a document"));
        let shown = state.read_with(cx, |s, _| {
            let rendered = s.rendered_text();
            let at = rendered.source().find("[[b]]").expect("the wikilink is in the source");
            rendered.range_for_source(at..at + "[[b]]".len()).expect("it renders")
        });
        assert_eq!(shown.len(), 1, "only the name shows, not its brackets: {shown:?}");
        let wiring = view.update(cx, |v, cx| v.link_wiring(cx));
        let opened = |url: &str| super::doc_links::click(&wiring.links, url);
        assert_eq!(opened("wiki:gone"), super::doc_links::Click::Nothing, "points nowhere");
        assert_eq!(super::doc_links::tooltip_text(&wiring.links, "wiki:gone"), "No doc named gone");
        let b = super::doc_links::Target { project: LOCAL.into(), path: "plans/b.md".into() };
        assert_eq!(opened("b.md"), super::doc_links::Click::Open(b.clone()), "a relative link resolves too");
        assert_eq!(opened("wiki:b"), super::doc_links::Click::Open(b));
        let follow = wiring.on_click();
        cx.update(|window, cx| follow(&"wiki:b".into(), &gpui::ClickEvent::default(), window, cx));
        cx.run_until_parked();
        view.read_with(cx, |v, _| assert_eq!(v.path.as_deref(), Some("plans/b.md"), "the link opened its document"));
    }

    /// t-pwjeg34t: the reader marks the first use of each glossary term in each section as glossary.match names it, over
    /// the source as it is, so a comment's quote still marks beside it.
    #[gpui::test]
    fn the_reader_marks_each_terms_first_use_per_section_beside_the_comment_marks(cx: &mut gpui::TestAppContext) {
        let body = "# Plan\n\nThe gate session runs. The gate session again.\n\n## Next\n\nA `gate session` in code, then the Gate Session.\n";
        let (shelf, view, cx) = commented(cx, body, vec![remark("one", "runs", false)], vec![]);
        *shelf.terms.lock().unwrap() = vec![super::data::Term { term: "gate session".into(), aliases: vec![], short: "The one session.".into(), definitions: 2 }];
        view.update_in(cx, |v, window, cx| v.read("plans/a.md".into(), window, cx));
        draw(cx);
        draw(cx);
        let state = view.read_with(cx, |v, _| v.markdown.clone().expect("a document"));
        let rendered = state.read_with(cx, |s, _| s.rendered_text());
        let marked: Vec<String> = view.read_with(cx, |v, _| v.term_marks_painted()).into_iter().map(|r| rendered.as_str()[r].to_owned()).collect();
        assert_eq!(marked, ["gate session", "Gate Session"], "the first use in each section, not in code");
        let quotes: Vec<String> = view.read_with(cx, |v, _| v.comment_marks().0).into_iter().map(|r| rendered.as_str()[r].to_owned()).collect();
        assert_eq!(quotes, ["runs"], "the comment's quote still marks");
        let wiring = view.update(cx, |v, cx| v.link_wiring(cx));
        assert_eq!(wiring.terms.get("ktrlr-term:0").as_deref(), Some("gate session: The one session. (2 definitions)"));
    }

    /// t-pwjeg34t: a `use:` glossary fence lists the terms the document uses, or the ones it names, once the daemon
    /// answers; a name nothing defines says so.
    #[gpui::test]
    fn a_use_fence_lists_the_documents_terms_once_they_land(cx: &mut gpui::TestAppContext) {
        let body = "# Plan\n\nThe gate session runs.\n\n```glossary\nuse: auto\n```\n\n```glossary\nuse: [trim, nowhere]\n```\n";
        let (shelf, view, cx) = commented(cx, body, vec![], vec![]);
        assert!(drawn(cx, "fence-glossary-use"), "the block draws before the terms land");
        let term = |name: &str, short: &str| super::data::Term { term: name.into(), aliases: vec![], short: short.into(), definitions: 1 };
        *shelf.terms.lock().unwrap() = vec![term("gate session", "The one session.")];
        *shelf.defined.lock().unwrap() = vec![term("trim", "Drops stale output.")];
        view.update_in(cx, |v, window, cx| v.read("plans/a.md".into(), window, cx));
        draw(cx);
        draw(cx);
        for selector in ["fence-glossary-use-0-defined", "fence-glossary-use-1-missing"] {
            assert!(drawn(cx, selector), "{selector}");
        }
        let listed = view.read_with(cx, |v, _| v.listed_terms.listed(&ktrlr_proto::glossary::Use::Named(vec!["trim".into(), "nowhere".into()])));
        assert_eq!(listed.iter().map(|(n, t)| (n.as_str(), t.as_ref().map(|t| t.short.as_str()))).collect::<Vec<_>>(), [("trim", Some("Drops stale output.")), ("nowhere", None)]);
        let auto = view.read_with(cx, |v, _| v.listed_terms.listed(&ktrlr_proto::glossary::Use::Auto));
        assert_eq!(auto.len(), 2, "the used term, then the named one: {auto:?}");
    }

    /// t-snnd9xut: the wheel scrolled the document only over its text column. The margins beside it
    /// scroll it too, and over the text it scrolls once, not twice.
    #[gpui::test]
    fn the_wheel_scrolls_the_document_from_its_margins_as_from_its_text(cx: &mut gpui::TestAppContext) {
        let filler: String = (0..120).map(|i| format!("Filler paragraph number {i} with a few words.\n\n")).collect();
        let (_, view, cx) = commented(cx, &format!("# Plan\n\n{filler}"), vec![], vec![]);
        let offset = |cx: &mut gpui::VisualTestContext| view.read_with(cx, |v, cx| v.markdown.as_ref().unwrap().read(cx).list_state().scroll_px_offset_for_scrollbar().y);
        let reader = cx.debug_bounds("drive-reader").expect("the reader is drawn");
        let wheel = |cx: &mut gpui::VisualTestContext, position: gpui::Point<gpui::Pixels>| {
            cx.simulate_event(gpui::ScrollEvent { position, delta: gpui::ScrollDelta::Pixels(gpui::point(gpui::px(0.0), gpui::px(-120.0))), ..Default::default() });
            draw(cx);
        };
        let start = offset(cx);
        wheel(cx, reader.origin + gpui::point(gpui::px(6.0), reader.size.height * 0.5));
        let from_margin = offset(cx);
        assert!(from_margin != start, "the left margin scrolls the document");
        wheel(cx, reader.center());
        let from_text = offset(cx);
        assert_eq!((from_text - from_margin).abs(), (from_margin - start).abs(), "the text scrolls by the same step, not twice");
        wheel(cx, reader.origin + gpui::point(reader.size.width - gpui::px(6.0), reader.size.height * 0.5));
        assert!(offset(cx) != from_text, "the right margin scrolls it too");
    }

    #[gpui::test]
    fn clearing_the_selection_takes_the_comment_button_away(cx: &mut gpui::TestAppContext) {
        let (_, _view, cx) = commented(cx, "Alpha beta gamma delta epsilon zeta eta theta iota kappa lambda mu nu xi omicron pi rho sigma\n", vec![], vec![]);
        drag_over_text(cx);
        assert!(cx.debug_bounds("drive-comment-pick").is_some());
        let reader = cx.debug_bounds("drive-reader").unwrap();
        cx.simulate_click(reader.origin + gpui::point(gpui::px(20.0), reader.size.height - gpui::px(20.0)), gpui::Modifiers::none());
        draw(cx);
        draw(cx);
        assert!(cx.debug_bounds("drive-comment-pick").is_none());
    }

    #[gpui::test]
    fn the_comments_dialog_has_a_note_field_that_reaches_the_backend_and_a_blank_one_is_none(cx: &mut gpui::TestAppContext) {
        let (shelf, view, _, cx) = sendable(cx, true);
        for (typed, expected) in [("  Start with the intro \n", "Some(\"Start with the intro\")"), ("   ", "None")] {
            view.update_in(cx, |v, window, cx| v.open_send_comments(window, cx));
            let dialog = send_dialog(&view, cx);
            dialog.read_with(cx, |d, _| assert!(d.has_note_field()));
            dialog.update_in(cx, |d, window, cx| d.type_note_for_test(typed, window, cx));
            draw(cx);
            let at = center_of(cx, "drive-send-row-s-1");
            cx.simulate_click(at, gpui::Modifiers::none());
            cx.simulate_keystrokes("secondary-enter");
            cx.run_until_parked();
            assert_eq!(shelf.comment_calls.lock().unwrap().last().cloned(), Some(format!("send_comments {LOCAL} plans/a.md s-1 note={expected}")));
            view.read_with(cx, |v, _| assert!(v.dialog.is_none()));
            *shelf.comments.lock().unwrap() = super::data::DocComments { draft: vec![remark("local/rc-9", "alpha one", false)], sent: vec![], sent_reviews: 0, cloud: vec![] };
            view.update_in(cx, |v, window, cx| v.fetch_comments(window, cx));
            cx.run_until_parked();
        }
    }

    #[gpui::test]
    fn the_plain_send_to_agent_dialog_has_no_note_field(cx: &mut gpui::TestAppContext) {
        let (_, view, _, cx) = shelved(cx, "plans/a.md", &["plans/a.md"]);
        running(&view, vec![agent("s-1", "build", "local", "", "idle")], false, cx);
        open_send(&view, cx);
        send_dialog(&view, cx).read_with(cx, |d, cx| assert!(!d.has_note_field() && d.note(cx).is_none()));
    }

    #[gpui::test]
    fn the_send_comments_command_passes_its_note_and_drops_a_blank_one(cx: &mut gpui::TestAppContext) {
        let (shelf, view, _, cx) = sendable(cx, true);
        for note in [Some("First"), Some("  ")] {
            let note = note.map(str::to_owned);
            view.update_in(cx, |v, window, cx| v.send_comments_command(LOCAL.to_owned(), None, Some("s-1".into()), note, false, Box::new(|_| {}), false, window, cx));
            cx.run_until_parked();
            *shelf.comments.lock().unwrap() = super::data::DocComments { draft: vec![remark("local/rc-9", "alpha one", false)], sent: vec![], sent_reviews: 0, cloud: vec![] };
            view.update_in(cx, |v, window, cx| v.fetch_comments(window, cx));
            cx.run_until_parked();
        }
        let calls = shelf.comment_calls.lock().unwrap().clone();
        let sends: Vec<&String> = calls.iter().filter(|c| c.starts_with("send_comments")).collect();
        assert_eq!(sends, [&format!("send_comments {LOCAL} plans/a.md s-1 note=Some(\"First\")"), &format!("send_comments {LOCAL} plans/a.md s-1 note=None")]);
    }

    /// A Drive shaped like the ktrlr repo's (Hayden, t-oz7opq7f: 460 files, 52 folders, most of them in two big folders),
    /// `scale` times over.
    fn large_tree(scale: usize) -> Vec<Entry> {
        let mut entries = Vec::new();
        for s in 0..scale {
            for (folder, subfolders, files) in [("design-docs", 10, 30), ("research", 8, 30), ("plans", 4, 10), ("workflows", 2, 6), ("screenshots", 3, 10), ("mockups", 2, 6), ("notes", 1, 4)] {
                let top = format!("{folder}-{s}");
                entries.push(entry(&top, Kind::Dir));
                for f in 0..files {
                    entries.push(entry(&format!("{top}/doc-{f:02}.md"), Kind::Markdown));
                }
                for sub in 0..subfolders {
                    entries.push(entry(&format!("{top}/topic-{sub}"), Kind::Dir));
                    for f in 0..files / 2 {
                        let kind = if f % 3 == 0 { Kind::Other } else { Kind::Markdown };
                        entries.push(entry(&format!("{top}/topic-{sub}/note-{f:02}.{}", if kind == Kind::Other { "png" } else { "md" }), kind));
                    }
                }
            }
        }
        entries
    }

    /// A Drive shaped like the recipinned repo's (Hayden, t-oz7opq7f: 31,099 files in 3,345 folders, nearly all of
    /// them a research folder nested eight to twelve levels deep): 3,279 folders and 30,618 files.
    fn deep_tree() -> Vec<Entry> {
        fn grow(entries: &mut Vec<Entry>, at: &str, depth: usize) {
            entries.push(entry(at, Kind::Dir));
            if depth == 7 {
                for f in 0..14 {
                    entries.push(entry(&format!("{at}/module_{f:02}.py"), Kind::Other));
                }
                return;
            }
            for b in 0..3 {
                grow(entries, &format!("{at}/pkg{depth}_{b}"), depth + 1);
            }
        }
        let mut entries = Vec::new();
        for b in 0..3 {
            grow(&mut entries, &format!("research/env/lib/site-{b}"), 1);
        }
        for top in ["research", "research/env", "research/env/lib"] {
            entries.push(entry(top, Kind::Dir));
        }
        entries
    }

    /// t-oz7opq7f: a large project's tree builds only the rows near its scroll, keeps its whole scroll range, and still
    /// scrolls a far row into view when it is shown in the tree.
    #[gpui::test]
    fn a_large_tree_builds_only_the_rows_in_view_and_still_reveals_a_far_one(cx: &mut gpui::TestAppContext) {
        cx.update(ktrlr_shell::init);
        let mut entries = large_tree(5);
        let fake = Arc::new(Fake { entries: Mutex::new(entries.clone()), body: Mutex::new(String::new()), modified: Mutex::new(String::new()) });
        let backend: Arc<dyn Backend> = fake;
        let props = json!({ "project": "local/drive/hay-kot/ktrlr" });
        let (view, cx) = cx.add_window_view(|window, cx| DriveView::new(backend, &props, window, cx));
        cx.run_until_parked();
        let draw = |cx: &mut gpui::VisualTestContext| cx.update(|window, cx| window.draw(cx).clear(cx));
        let row = |cx: &mut gpui::VisualTestContext, path: &str| cx.debug_bounds(Box::leak(format!("drive-row-{path}").into_boxed_str()));
        super::data::sort_tree(&mut entries);
        let (first, last) = (entries[0].path.clone(), entries[entries.len() - 1].path.clone());
        draw(cx);
        draw(cx);
        assert!(row(cx, &first).is_some(), "the top row is built");
        assert!(row(cx, &last).is_none(), "the last of {} rows is not built while it is far out of view", entries.len());
        let (range, viewport) = view.read_with(cx, |v, _| (v.scroll.max_offset().y, v.scroll.bounds()));
        let rows_height = entries.len() as f32 * f32::from(crate::settings::z(super::ROW_HEIGHT));
        assert!(f32::from(range) >= rows_height - f32::from(viewport.size.height), "spacers keep the scroll range of every row: {range:?} for {rows_height} px of rows");

        view.update_in(cx, |v, window, cx| v.locate(Some(last.clone()), false, window, cx)).expect("the tree lists it");
        draw(cx);
        let shown = row(cx, &last).expect("the far row is built once it is shown in the tree");
        assert!(shown.top() >= viewport.top() && shown.bottom() <= viewport.bottom() + gpui::px(1.0), "and it is scrolled into view: {shown:?} in {viewport:?}");
        assert!(row(cx, &first).is_none(), "the top row is no longer built");

        view.update_in(cx, |v, window, cx| v.locate(Some(first.clone()), false, window, cx)).expect("the tree lists it");
        draw(cx);
        let shown = row(cx, &first).expect("back at the top");
        assert!(shown.top() >= viewport.top(), "the top row is in view again: {shown:?} in {viewport:?}");
    }

    /// Frame times while the Files tree of a large project scrolls: `mise run cargo test -p ktrlr --bin ktrlr -- --ignored large_tree_scroll_frames --nocapture`.
    #[gpui::test]
    #[ignore = "a benchmark: prints frame times"]
    fn large_tree_scroll_frames(cx: &mut gpui::TestAppContext) {
        cx.update(ktrlr_shell::init);
        for (name, entries, frames) in [("ktrlr-sized", large_tree(1), 120), ("5x ktrlr", large_tree(5), 120), ("recipinned-sized", deep_tree(), 20)] {
            scroll_frames(cx, name, entries, frames);
        }
    }

    fn scroll_frames(cx: &mut gpui::TestAppContext, name: &str, entries: Vec<Entry>, scrolls: usize) {
        use gpui::{ScrollDelta, ScrollEvent, point, px};
        let count = entries.len();
        let fake = Arc::new(Fake { entries: Mutex::new(entries), body: Mutex::new("# Notes\n\nSome text about the plan.\n\n".repeat(40)), modified: Mutex::new(String::new()) });
        let backend: Arc<dyn Backend> = fake;
        let props = json!({ "project": "local/drive/hay-kot/ktrlr", "path": "design-docs-0/doc-03.md" });
        let (_view, cx) = cx.add_window_view(|window, cx| DriveView::new(backend, &props, window, cx));
        cx.run_until_parked();
        cx.update(|window, cx| window.draw(cx).clear(cx));
        let files = cx.debug_bounds("drive-files").expect("the tree shows its Files section");
        let at = point(files.center().x, files.bottom() + px(60.0));
        let mut frames = Vec::new();
        for i in 0..scrolls {
            let down = if i < scrolls / 2 { -90.0 } else { 90.0 };
            cx.simulate_event(ScrollEvent { position: at, delta: ScrollDelta::Pixels(point(px(0.0), px(down))), ..Default::default() });
            let start = std::time::Instant::now();
            cx.update(|window, cx| window.draw(cx).clear(cx));
            frames.push(start.elapsed().as_secs_f64() * 1000.0);
        }
        frames.sort_by(f64::total_cmp);
        let at = |q: f64| frames[((frames.len() - 1) as f64 * q).round() as usize];
        println!("{name} ({count} entries): frame p50 {:.2} ms, p99 {:.2} ms, max {:.2} ms", at(0.5), at(0.99), at(1.0));
    }

    /// A reader on `plans/a.md` of a machine only this test names, with "Half a thought" typed in the open comment box.
    fn typing_a_comment<'a>(cx: &'a mut gpui::TestAppContext, machine: &str) -> (Arc<Shelf>, gpui::Entity<DriveView>, Events, &'a mut gpui::VisualTestContext) {
        let (shelf, view, events, cx) = shelved(cx, "plans/other.md", &["plans/a.md", "plans/other.md"]);
        *shelf.body.lock().unwrap() = Some("# Plan\n\nAlpha beta\n".to_owned());
        view.update_in(cx, |v, window, cx| v.open(Some(format!("{machine}/drive/acme/app")), Some("plans/a.md".into()), window, cx));
        draw(cx);
        draw(cx);
        select_all(&view, cx);
        view.update_in(cx, |v, window, cx| v.open_composer_here(window, cx));
        type_comment(&view, "Half a thought", cx);
        (shelf, view, events, cx)
    }

    fn read_after_a_gap(view: &gpui::Entity<DriveView>, machine: &str, cx: &mut gpui::VisualTestContext) {
        crate::daemon::count_gap_for_test(machine);
        view.update_in(cx, |v, window, cx| v.changed(window, cx));
        draw(cx);
        draw(cx);
    }

    #[track_caller]
    fn still_typing(view: &gpui::Entity<DriveView>, when: &str, cx: &mut gpui::VisualTestContext) {
        let typed = view.read_with(cx, |v, cx| v.comments.composer.as_ref().map(|c| c.input.read(cx).value().to_string()));
        assert_eq!(typed.as_deref(), Some("Half a thought"), "the comment box {when}");
        assert!(cx.debug_bounds("drive-composer").is_some(), "the comment box is drawn {when}");
    }

    #[gpui::test]
    fn a_comment_being_typed_stays_when_the_document_is_read_again_after_a_gap(cx: &mut gpui::TestAppContext) {
        let (shelf, view, _, cx) = typing_a_comment(cx, "gap-comment");
        *shelf.body.lock().unwrap() = Some("# Plan\n\nAlpha beta gamma\n".to_owned());
        read_after_a_gap(&view, "gap-comment", cx);
        view.read_with(cx, |v, _| assert!(v.markdown_body().is_some_and(|b| b.contains("gamma")), "the document was read again"));
        still_typing(&view, "after a gap", cx);

        *shelf.read_error.lock().unwrap() = Some(ReadError::Other("gap-comment is offline".into()));
        shelf.list_fails.store(true, std::sync::atomic::Ordering::SeqCst);
        read_after_a_gap(&view, "gap-comment", cx);
        still_typing(&view, "while the machine does not answer", cx);

        *shelf.read_error.lock().unwrap() = None;
        shelf.list_fails.store(false, std::sync::atomic::Ordering::SeqCst);
        *shelf.body.lock().unwrap() = Some("# Plan\n\nAlpha beta delta\n".to_owned());
        view.update_in(cx, |v, window, cx| v.changed(window, cx));
        draw(cx);
        view.read_with(cx, |v, _| assert!(v.markdown_body().is_some_and(|b| b.contains("delta")), "the next news reads the document that failed"));
        still_typing(&view, "once the machine is back", cx);

        view.update_in(cx, |v, window, cx| v.save_comment(window, cx));
        cx.run_until_parked();
        view.read_with(cx, |v, _| assert!(v.comments.composer.is_none() && v.comments.data.draft.len() == 1, "it saves on the same document"));
    }

    #[gpui::test]
    fn a_document_that_left_in_a_gap_closes_only_after_the_comment_being_typed(cx: &mut gpui::TestAppContext) {
        let (shelf, view, events, cx) = typing_a_comment(cx, "gap-gone");
        shelf.entries.lock().unwrap().retain(|e| e.path != "plans/a.md");
        *shelf.read_error.lock().unwrap() = Some(ReadError::NotFound("no plans/a.md".into()));
        read_after_a_gap(&view, "gap-gone", cx);
        still_typing(&view, "after the document left", cx);
        assert!(gone(&events).is_empty(), "the reader keeps the document under the comment box");

        view.update_in(cx, |v, window, cx| v.close_composer(window, cx));
        cx.run_until_parked();
        assert_eq!(gone(&events).len(), 1, "with the box closed the document closes too");
    }

    #[gpui::test]
    fn a_comment_being_typed_follows_a_document_that_moves(cx: &mut gpui::TestAppContext) {
        let (shelf, view, _, cx) = typing_a_comment(cx, "gap-moved");
        shelf.entries.lock().unwrap().iter_mut().filter(|e| e.path == "plans/a.md").for_each(|e| e.path = "plans/b.md".into());
        view.update_in(cx, |v, window, cx| v.follow(&[the_move("plans/a.md", "plans/b.md")], window, cx));
        draw(cx);
        view.read_with(cx, |v, _| assert_eq!(v.path.as_deref(), Some("plans/b.md")));
        still_typing(&view, "after the move", cx);
    }

    #[gpui::test]
    fn an_edit_or_a_reply_being_typed_shows_when_its_comment_left_in_a_gap(cx: &mut gpui::TestAppContext) {
        let (shelf, view, cx) = commented(cx, "# Plan\n\nAlpha beta\n", vec![remark("local/rc-1", "Alpha", false)], vec![]);
        view.update_in(cx, |v, window, cx| {
            let comment = v.comments.data.draft[0].clone();
            v.open_composer(comment.quote.clone(), comment.lines, Some(&comment), window, cx);
        });
        type_comment(&view, "Half a thought", cx);
        *shelf.comments.lock().unwrap() = Default::default();
        view.update_in(cx, |v, window, cx| v.fetch_comments(window, cx));
        draw(cx);
        draw(cx);
        still_typing(&view, "after the draft left", cx);
        *shelf.comments.lock().unwrap() = super::data::DocComments { draft: vec![remark("local/rc-1", "Alpha", false)], ..Default::default() };
        view.update_in(cx, |v, window, cx| v.fetch_comments(window, cx));
        draw(cx);
        draw(cx);
        still_typing(&view, "after the draft came back", cx);
        assert!(cx.debug_bounds("drive-comment-editor-0").is_none(), "the box is drawn once");
        view.update_in(cx, |v, window, cx| v.save_comment(window, cx));
        cx.run_until_parked();
        let saved = shelf.comment_calls.lock().unwrap().last().cloned().unwrap();
        assert!(saved.contains("quote=\"Alpha\"") && saved.contains("id=None"), "it saves as a new comment on the same text: {saved}");

        let (shelf, view, cx) = commented(cx, "# Plan\n\nAlpha beta\n", vec![remark("local/rc-1", "Alpha", false)], vec![]);
        view.update_in(cx, |v, window, cx| {
            let comment = v.comments.data.draft[0].clone();
            v.open_composer(comment.quote.clone(), comment.lines, Some(&comment), window, cx);
        });
        *shelf.comments.lock().unwrap() = Default::default();
        view.update_in(cx, |v, window, cx| v.fetch_comments(window, cx));
        cx.run_until_parked();
        view.read_with(cx, |v, _| assert!(v.comments.composer.is_none(), "an edit that changed nothing has no text to keep"));

        let (shelf, view, cx) = cloud_threads(cx);
        view.update_in(cx, |v, window, cx| v.open_reply("th-1".into(), window, cx));
        type_comment(&view, "Half a thought", cx);
        *shelf.comments.lock().unwrap() = Default::default();
        view.update_in(cx, |v, window, cx| v.fetch_comments(window, cx));
        draw(cx);
        draw(cx);
        still_typing(&view, "after the thread left", cx);
    }

    #[gpui::test]
    fn another_project_ends_the_hold_on_a_document(cx: &mut gpui::TestAppContext) {
        let (shelf, view, _, cx) = typing_a_comment(cx, "gap-held");
        *shelf.read_error.lock().unwrap() = Some(ReadError::Other("gap-held is offline".into()));
        read_after_a_gap(&view, "gap-held", cx);
        view.update_in(cx, |v, window, cx| {
            assert!(v.document_held);
            v.open(Some("gap-other/drive/acme/app".into()), None, window, cx);
            assert!(!v.document_held, "every news would list the project again");
        });
    }

    #[gpui::test]
    fn a_move_of_the_document_that_opens_next_does_not_take_the_comments_of_the_shown_one(cx: &mut gpui::TestAppContext) {
        let (_, view, _, cx) = typing_a_comment(cx, "gap-next");
        view.update_in(cx, |v, window, cx| {
            v.read("plans/other.md".into(), window, cx);
            v.follow(&[the_move("plans/other.md", "plans/next.md")], window, cx);
        });
        cx.run_until_parked();
        view.read_with(cx, |v, _| {
            assert_eq!(v.path.as_deref(), Some("plans/next.md"));
            assert!(v.comments.composer.is_none(), "a comment on a.md would save on next.md");
        });
    }
}
