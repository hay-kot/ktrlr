//! The Drive view (`{ "view": "drive" }`, owned by the drive feature): a project picker over
//! every machine's projects, the project's folders and documents as a tree, and the open
//! document in the reader. It is the Drive page and can open in any pane. Reads go through the
//! `drive.*` ops on the background executor, and `drive.changed` (counted in `daemon.rs`) reads
//! the open project and document again. An HTML document shows in a web view where ktrlr can
//! embed one (`web`), and as source elsewhere.

mod browser;
pub mod data;
pub mod fences;
pub mod icons;
pub mod mermaid;
pub mod reader;
mod resize;
pub mod web;

use std::cell::Cell;
use std::collections::HashSet;
use std::rc::Rc;
use std::sync::Arc;

use gpui::prelude::FluentBuilder as _;
use gpui::*;
use gpui_base::TextViewState;
use serde_json::Value;

use crate::settings::{color as c, z};
use crate::ui::{self, Icon, Select, SelectEvent, SelectItem, sidebar_icons};
pub use data::{Backend, DaemonBackend, NoDaemon};
use crate::daemon::Move;
use data::{Document, Entry, Kind, Projects, ReadError};

pub const VIEW: &str = "drive";

const ROW_HEIGHT: f32 = 26.0;
/// The reader's top bar; the tree's picker row is the same height, so the two lines up.
const TOP_BAR_HEIGHT: f32 = crate::ui::shell::BAR;
/// The note above an HTML document's source, a fixed row so the source never moves under it.
const NOTE_ROW_HEIGHT: f32 = 30.0;
/// How many files the tree's Recent section lists.
const RECENT: usize = 8;

/// What the view tells the window: the document it shows, so a pane keeps it across a restart.
#[derive(Clone, Debug, PartialEq)]
pub enum DriveEvent {
    Opened { project: String, path: Option<String>, title: Option<String> },
    /// The open document no longer exists: it was deleted, or renamed by something that left no move to follow.
    /// The view has cleared it. The window closes a pane that was made for the document.
    Gone { project: String, path: String },
    /// The page took the keyboard (a click in it). AppKit delivers that click to the web view, so
    /// the pane's own mouse listener never sees it.
    Focused,
    /// A diagram card's full-screen button: the window shows diagram `index`, whose text is `source`.
    ShowDiagram { index: usize, source: String },
}

impl EventEmitter<DriveEvent> for DriveView {}

#[derive(Clone, Debug, PartialEq)]
enum Load<T> {
    Loading,
    Ready(T),
    Failed(String),
}

pub struct DriveView {
    backend: Arc<dyn Backend>,
    projects: Load<Projects>,
    project: Option<String>,
    entries: Load<Vec<Entry>>,
    folded: HashSet<String>,
    path: Option<String>,
    document: Option<Load<Document>>,
    markdown: Option<Entity<TextViewState>>,
    /// A file that is not Markdown, by its path: a new path gets a new editor, for its language.
    code: Option<(String, Entity<gpui_base::input::EditorState>)>,
    picker: Entity<Select>,
    /// The `drive.changed` counts this view last read at: the project list's and the shown project's.
    seen: (u64, u64),
    /// How far into the daemon's log of moves this view has read, so each move reaches it once.
    moves_cursor: u64,
    /// `daemon::connects()` when this view last read everything: a reconnect reads it all again.
    connects: u64,
    /// The reader pane's width on the last frame, which centers the text column.
    pane_width: Rc<Cell<Pixels>>,
    /// The reader's text column, which sizes the diagram cards.
    column_width: mermaid::card::ColumnWidth,
    tree: resize::TreeWidth,
    /// The tree's Recent and Files sections, folded to their headers.
    recent_folded: bool,
    files_folded: bool,
    scroll: ScrollHandle,
    /// The open HTML document's web view, where ktrlr can make one.
    web: Option<WebSlot>,
    web_factory: web::WebFactory,
    /// The root's `window_blur`: with it the window shows its own backdrop behind the page's frame.
    window_blur: bool,
    _subscriptions: Vec<Subscription>,
    _watch: Task<()>,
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
    _focus: Subscription,
}

impl DriveView {
    /// `props` is the pane's: `project` and `path` to open, both optional.
    pub fn new(backend: Arc<dyn Backend>, props: &Value, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let picker = cx.new(|cx| {
            let mut select = Select::new("drive-project", window, cx);
            select.set_placeholder("Pick a project", cx);
            select.set_empty_text("No Drive projects yet", cx);
            select.set_leading_icon(Some(Icon::Folder));
            select.set_compact(true);
            select.searchable("Search projects", None, window, cx);
            select
        });
        let weak = cx.entity().downgrade();
        let subscriptions = vec![
            cx.subscribe_in(&picker, window, |this, _, event: &SelectEvent, window, cx| {
                let SelectEvent::Change(item) = event;
                this.open(Some(item.value.to_string()), None, window, cx);
            }),
            cx.intercept_keystrokes(move |event, window, cx| {
                let Some(this) = weak.upgrade() else { return };
                let picker = this.read(cx).picker.clone();
                if picker.read(cx).has_focus(window, cx) && picker.update(cx, |s, cx| s.handle_key(&event.keystroke, window, cx)) {
                    cx.stop_propagation();
                }
            }),
        ];
        // The daemon state is one per process: under test, a change another test makes would wake this view from that
        // test's thread, which the test scheduler refuses. Tests call `changed` themselves.
        let watch = if cfg!(test) {
            Task::ready(())
        } else {
            let changes = crate::daemon::watch();
            cx.spawn_in(window, async move |this, cx| {
                while changes.recv().await.is_ok() {
                    if this.update_in(cx, |this, window, cx| this.changed(window, cx)).is_err() {
                        break;
                    }
                }
            })
        };
        let mut view = DriveView {
            backend,
            projects: Load::Loading,
            // `open` below sets it: set here, `open` would see no change and never load the tree.
            project: None,
            entries: Load::Loading,
            folded: HashSet::new(),
            path: None,
            document: None,
            markdown: None,
            code: None,
            picker,
            seen: (0, 0),
            moves_cursor: crate::daemon::drive_moves_now(),
            connects: crate::daemon::connects(),
            pane_width: Rc::new(Cell::new(px(0.0))),
            column_width: mermaid::card::ColumnWidth::default(),
            tree: resize::TreeWidth::load(),
            recent_folded: false,
            files_folded: false,
            scroll: ScrollHandle::new(),
            web: None,
            web_factory: web::create,
            window_blur: false,
            _subscriptions: subscriptions,
            _watch: watch,
        };
        view.load_projects(window, cx);
        if let Some(project) = props["project"].as_str() {
            view.open(Some(project.to_owned()), props["path"].as_str().map(str::to_owned), window, cx);
        }
        view
    }

    fn load<T: Send + 'static>(&self, window: &Window, cx: &mut Context<Self>, work: impl FnOnce(Arc<dyn Backend>) -> T + Send + 'static, done: impl FnOnce(&mut Self, T, &mut Window, &mut Context<Self>) + 'static) {
        let backend = self.backend.clone();
        let fetch = cx.background_executor().spawn(async move { work(backend) });
        cx.spawn_in(window, async move |this, cx| {
            let result = fetch.await;
            this.update_in(cx, |this, window, cx| done(this, result, window, cx)).ok();
        })
        .detach();
    }

    fn load_projects(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.seen.0 = crate::daemon::drive_changes(None);
        self.load(window, cx, |b| b.projects(), |this, result, window, cx| {
            this.projects = match result {
                Ok(projects) => Load::Ready(projects),
                Err(e) => Load::Failed(e),
            };
            this.fill_picker(cx);
            // With no project asked for, the first one opens, so the page never starts empty.
            if this.project.is_none()
                && let Load::Ready(p) = &this.projects
                && let Some(first) = data::by_machine(&p.projects).first().map(|p| p.id.clone())
            {
                this.open(Some(first), None, window, cx);
            }
            cx.notify();
        });
    }

    fn fill_picker(&mut self, cx: &mut Context<Self>) {
        let Load::Ready(projects) = &self.projects else { return };
        let many = projects.projects.iter().any(|p| p.machine != crate::daemon::LOCAL_MACHINE);
        let items: Vec<SelectItem> = data::by_machine(&projects.projects)
            .into_iter()
            .map(|p| {
                let count = format!("{} {}", p.documents, if p.documents == 1 { "document" } else { "documents" });
                let detail = if many { format!("{} · {count}", p.machine) } else { count };
                SelectItem::new(p.id.clone(), p.name.clone()).detail(detail).keywords([p.machine.clone()])
            })
            .collect();
        let selected = self.project.as_ref().and_then(|id| items.iter().find(|i| i.value.as_ref() == id).cloned());
        self.picker.update(cx, |s, cx| {
            s.set_items(items, cx);
            s.set_selected(selected, cx);
        });
    }

    /// Shows `project` (else the one shown) and opens `path` in it, if given. What `drive.open` asks for.
    pub fn open(&mut self, project: Option<String>, path: Option<String>, window: &mut Window, cx: &mut Context<Self>) {
        let project = project.or_else(|| self.project.clone());
        let Some(project) = project else { return };
        if self.project.as_deref() != Some(&project) || matches!(self.entries, Load::Failed(_)) {
            self.project = Some(project.clone());
            self.folded.clear();
            self.path = None;
            self.document = None;
            self.markdown = None;
            self.code = None;
            self.web = None;
            self.fill_picker(cx);
            self.load_entries(window, cx);
        }
        match path {
            Some(path) => self.read(path, window, cx),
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
        self.load(window, cx, move |b| b.list(&project), move |this, result, _, cx| {
            if this.project.as_deref() != Some(&asked) {
                return;
            }
            this.entries = match result {
                Ok(entries) => Load::Ready(entries),
                Err(e) => Load::Failed(e),
            };
            cx.notify();
        });
    }

    fn read(&mut self, path: String, window: &mut Window, cx: &mut Context<Self>) {
        let Some(project) = self.project.clone() else { return };
        if self.path.as_deref() != Some(&path) {
            self.document = Some(Load::Loading);
        }
        self.path = Some(path.clone());
        let (asked_project, asked_path) = (project.clone(), path.clone());
        self.load(window, cx, move |b| {
            // The list runs in the same job, so a document counts as gone only when a read said "not found" and a
            // list that loaded does not have it: an offline machine fails both and is not read as a delete.
            match b.read(&project, &path) {
                Err(ReadError::NotFound(_)) if matches!(b.list(&project), Ok(entries) if entries.iter().all(|e| e.path != path)) => Err(None),
                other => other.map_err(Some),
            }
        }, move |this, result, window, cx| {
            if this.project.as_deref() != Some(&asked_project) || this.path.as_deref() != Some(&asked_path) {
                return;
            }
            match result {
                Err(None) => return this.document_gone(asked_project, asked_path, window, cx),
                Ok(doc) if doc.kind == Kind::Html => {
                    this.show_html(&doc, window, cx);
                    this.document = Some(Load::Ready(doc));
                }
                Ok(doc) if doc.kind == Kind::Other => {
                    this.web = None;
                    match &this.code {
                        Some((path, state)) if *path == asked_path => state.update(cx, |s, cx| s.set_value(doc.body.clone(), window, cx)),
                        _ => this.code = Some((asked_path.clone(), reader::code_state(&doc.body, &asked_path, window, cx))),
                    }
                    this.document = Some(Load::Ready(doc));
                }
                Ok(doc) => {
                    this.web = None;
                    let text = reader::with_header(&header(&doc), &doc.body);
                    match &this.markdown {
                        Some(state) => state.update(cx, |s, cx| s.set_text(&text, cx)),
                        None => this.markdown = Some(reader::state(&text, cx)),
                    }
                    this.ask_for_diagrams(&doc.body, cx);
                    this.document = Some(Load::Ready(doc));
                }
                Err(Some(e)) => this.document = Some(Load::Failed(e.message().to_owned())),
            }
            cx.emit(DriveEvent::Opened { project: asked_project, path: Some(asked_path), title: this.title() });
            cx.notify();
        });
        cx.notify();
    }

    fn document_gone(&mut self, project: String, path: String, window: &mut Window, cx: &mut Context<Self>) {
        self.path = None;
        self.document = None;
        self.markdown = None;
        self.code = None;
        self.web = None;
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
                *open = to;
                followed = true;
            }
            self.folded = self.folded.drain().map(|dir| rewritten(&dir, mv).unwrap_or(dir)).collect();
        }
        if followed && let Some(path) = self.path.clone() {
            self.load_entries(window, cx);
            self.read(path, window, cx);
        }
        cx.notify();
    }

    /// Shows an HTML document in a web view, a new one when it is another document than the view's.
    /// Without one (no embedding on this platform, or the view failed) its source shows in the code view.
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
            _ => self.code = Some((doc.path.clone(), reader::code_state(&doc.body, &doc.path, window, cx))),
        }
    }

    fn make_surface(&mut self, project: &str, path: &str, window: &mut Window, cx: &mut Context<Self>, modified: &str) -> Option<WebSlot> {
        let (opens, requests) = async_channel::unbounded::<String>();
        let events = web::WebEvents {
            open_document: Box::new(move |path| {
                opens.try_send(path).ok();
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
        let focus = cx.on_focus(&surface.focus_handle(), window, |_, _, cx| cx.emit(DriveEvent::Focused));
        Some(WebSlot { project: project.to_owned(), path: path.to_owned(), surface, modified: modified.to_owned(), _opens: opens, _focus: focus })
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
            None => fences::mermaid_fences(body)
                .into_iter()
                .nth(index)
                .map(|fence| fence.source)
                .ok_or_else(|| format!("no diagram {index}"))?,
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
    pub fn diagrams(
        &self,
        cx: &mut Context<Self>,
    ) -> Result<(Value, Vec<(usize, Arc<str>)>), String> {
        let body = self
            .markdown_body()
            .ok_or("no Markdown document on screen")?
            .to_owned();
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
                    if let mermaid::RenderError::Syntax {
                        line: Some(line), ..
                    } = error
                    {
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
        self.web = Some(WebSlot { project: project.clone(), path: path.clone(), surface: page, modified: String::new(), _opens: Task::ready(()), _focus: focus });
        let doc = Document { project, path, kind: Kind::Html, title: None, front_matter: None, body: String::new(), modified: String::new() };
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
        self.connects = crate::daemon::connects();
        self.load_projects(window, cx);
        if self.project.is_some() {
            self.load_entries(window, cx);
        }
        if let Some(path) = self.path.clone() {
            self.read(path, window, cx);
        }
        cx.notify();
    }

    /// A `drive.changed` (or any daemon change) came in: read again what it touched.
    fn changed(&mut self, window: &mut Window, cx: &mut Context<Self>) {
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
        if root_moved || matches!(self.projects, Load::Failed(_)) || unreachable_came_back(&self.projects, crate::daemon::machine_connected) {
            self.load_projects(window, cx);
        }
        let Some(project) = self.project.clone() else { return };
        // A read that failed (the daemon was still starting, a machine was offline) is tried again on the next change.
        let failed = matches!(self.entries, Load::Failed(_)) || matches!(self.document, Some(Load::Failed(_)));
        if failed || crate::daemon::drive_changes(Some(&project)) != self.seen.1 || root_moved {
            self.load_entries(window, cx);
            if let Some(path) = self.path.clone() {
                self.read(path, window, cx);
            }
        }
    }

    fn title(&self) -> Option<String> {
        match &self.document {
            Some(Load::Ready(doc)) => title_of(doc),
            _ => None,
        }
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
            if let Load::Failed(e) = &self.projects {
                return failed_note(e.clone(), "drive-projects-retry", cx);
            }
            return note(no_project(&self.projects)).into_any_element();
        }
        let entries = match &self.entries {
            Load::Ready(entries) => entries,
            Load::Loading => return note("Loading…").into_any_element(),
            Load::Failed(e) => return failed_note(e.clone(), "drive-tree-retry", cx),
        };
        if entries.is_empty() {
            return note("No documents in this project").into_any_element();
        }
        let recent = data::recent(entries, RECENT);
        let rows = if self.files_folded { Vec::new() } else { data::tree_rows(entries, &self.folded) };
        div()
            .id("drive-tree")
            .flex()
            .flex_col()
            .overflow_y_scroll()
            .track_scroll(&self.scroll)
            .child(section_heading("drive-recent", "Recent", self.recent_folded, cx.listener(|this, _, _, cx| {
                this.recent_folded = !this.recent_folded;
                cx.notify();
            })))
            .when(!self.recent_folded, |d| d.child(div().py(z(4.0)).children(recent.into_iter().map(|entry| self.render_recent(entry, cx)))))
            .child(section_heading("drive-files", "Files", self.files_folded, cx.listener(|this, _, _, cx| {
                this.files_folded = !this.files_folded;
                cx.notify();
            })))
            .when(!self.files_folded, |d| d.child(div().py(z(4.0)).children(rows.into_iter().map(|entry| self.render_row(entry, cx)))))
            .into_any_element()
    }

    /// A Recent row: the file's icon, its label and how long ago it changed.
    fn render_recent(&self, entry: &Entry, cx: &mut Context<Self>) -> AnyElement {
        let path = entry.path.clone();
        let selected = self.path.as_deref() == Some(entry.path.as_str());
        let mono = crate::settings::get().font_family.clone();
        let row = div()
            .id(SharedString::from(format!("drive-recent-{path}")))
            .flex()
            .items_center()
            .gap(z(8.0))
            .h(z(ROW_HEIGHT))
            .pl(z(16.0))
            .pr(z(12.0))
            .text_size(z(12.5))
            .text_color(c("foreground"))
            .cursor_pointer()
            .when(!selected, |d| d.hover(|s| s.bg(c("row_step"))))
            .child(icons::image(icons::for_file(entry.name()), z(sidebar_icons::ROW_ICON)))
            .child(div().flex_1().min_w_0().truncate().child(entry.label().to_owned()))
            .child(div().flex_none().font_family(mono).text_size(z(11.0)).text_color(c("dim")).child(crate::ui::time::ago(&entry.modified)))
            .on_click(cx.listener(move |this, _, window, cx| this.read(path.clone(), window, cx)));
        if selected { ui::quiet_selection(row) } else { row }.into_any_element()
    }

    fn render_row(&self, entry: &Entry, cx: &mut Context<Self>) -> AnyElement {
        let path = entry.path.clone();
        let selected = self.path.as_deref() == Some(entry.path.as_str());
        let dir = entry.kind == Kind::Dir;
        let open = !self.folded.contains(&entry.path);
        // Files keep the chevron's place, so a file's icon lines up with its folder's.
        let chevron = div().flex_none().w(z(sidebar_icons::CHEVRON)).when(dir, |d| d.child(ui::icon(if open { Icon::ChevronDown } else { Icon::ChevronRight }, sidebar_icons::CHEVRON, c("dim"))));
        let icon = if dir { icons::for_folder(entry.name(), open) } else { icons::for_file(entry.name()) };
        let row = div()
            .id(SharedString::from(format!("drive-row-{path}")))
            .flex()
            .items_center()
            .gap(z(6.0))
            .h(z(ROW_HEIGHT))
            .pl(z(10.0 + 16.0 * entry.depth() as f32))
            .pr(z(10.0))
            .text_size(z(12.5))
            .text_color(c("foreground"))
            .cursor_pointer()
            .when(!selected, |d| d.hover(|s| s.bg(c("row_step"))))
            .child(chevron)
            .child(icons::image(icon, z(sidebar_icons::ROW_ICON)))
            .child(div().flex_1().min_w_0().truncate().child(entry.label().to_owned()))
            .on_click(cx.listener(move |this, _, window, cx| {
                if dir {
                    this.toggle(&path, cx);
                } else {
                    this.read(path.clone(), window, cx);
                }
            }));
        if selected { ui::quiet_selection(row) } else { row }.into_any_element()
    }

    fn render_reader(&self, cx: &mut Context<Self>) -> AnyElement {
        let toggle = ui::icon_button("drive-tree-toggle", Icon::Sidebar, false)
            .tooltip(|_, cx| cx.new(|_| ui::Tip("Show or hide files".into())).into())
            .on_click(cx.listener(|this, _, _, cx| this.toggle_tree(cx)));
        let doc = match &self.document {
            Some(Load::Ready(doc)) => doc,
            other => {
                let body = match other {
                    Some(Load::Loading) => note("Loading…").into_any_element(),
                    Some(Load::Failed(e)) => failed_note(e.clone(), "drive-reader-retry", cx),
                    _ => note("Pick a document").into_any_element(),
                };
                return div().flex().flex_col().size_full().child(top_bar(toggle, None)).child(body).into_any_element();
            }
        };
        let body = match (&doc.kind, &self.markdown) {
            (Kind::Html, _) => match &self.web {
                Some(web) => {
                    web.surface.sync_look(&web::Look { dark: crate::settings::get().dark, background: c("background"), zoom: crate::settings::zoom(), blurred: self.window_blur }, cx);
                    // A page under the pointer swallows its mouse moves, which a GPUI drag (a tree row, a mod's
                    // panel) and the tree's own resize need to follow it across the pane.
                    web.surface.element(cx.has_active_drag() || self.tree.resizing.is_some())
                }
                None => html_source(doc, self.code.as_ref().map(|(_, state)| state)),
            },
            (Kind::Other, _) => match &self.code {
                Some((_, state)) => reader::code_view(state).into_any_element(),
                None => div().into_any_element(),
            },
            (Kind::Markdown, Some(state)) => {
                let this = cx.weak_entity();
                let full_screen: mermaid::card::OpenFullScreen = Arc::new(move |index, source, cx| {
                    this.update(cx, |_, cx| cx.emit(DriveEvent::ShowDiagram { index, source })).ok();
                });
                reader::column(state, self.pane_width.clone(), self.column_width.clone(), Some(full_screen)).into_any_element()
            }
            _ => div().into_any_element(),
        };
        div().flex().flex_col().size_full().child(top_bar(toggle, Some(doc))).child(div().flex_1().min_h_0().child(body)).into_any_element()
    }
}

/// The document's name, its folder and how long ago it changed, in a row that stays put.
/// The toggle for the tree, then the document's name, folder and age, in a row that stays put.
fn top_bar(toggle: Stateful<Div>, doc: Option<&Document>) -> Div {
    let path = doc.map_or("", |d| d.path.as_str());
    let (folder, name) = path.rsplit_once('/').unwrap_or(("", path));
    let mono = crate::settings::get().font_family.clone();
    let age = doc.map(|d| crate::ui::time::ago(&d.modified)).unwrap_or_default();
    let quiet = |text: String| div().flex_none().font_family(mono.clone()).text_size(z(11.5)).text_color(c("dim")).child(text);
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
        .child(toggle)
        .child(div().min_w_0().truncate().text_size(z(13.0)).font_weight(FontWeight::SEMIBOLD).child(name.to_owned()))
        .when(!folder.is_empty(), |d| d.child(quiet(folder.to_owned())))
        .when(!folder.is_empty() && !age.is_empty(), |d| d.child(quiet("·".to_owned())))
        .when(!age.is_empty(), |d| d.child(quiet(age)))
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

/// An HTML document's source under a one-line note, where the page cannot render here: the note
/// offers the system browser instead.
fn html_source(doc: &Document, code: Option<&Entity<gpui_base::input::EditorState>>) -> AnyElement {
    let copy = doc.clone();
    let open = div()
        .id("drive-open-in-browser")
        .flex_none()
        .text_color(c("accent"))
        .cursor_pointer()
        .hover(|s| s.underline())
        .child("Open in browser")
        .on_click(move |_, _, _| {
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
        .text_size(z(12.0))
        .text_color(c("dim"))
        .child(div().flex_1().min_w_0().truncate().child("This ktrlr shows HTML as source. The browser runs it without the sandbox."))
        .child(open);
    let source = match code {
        Some(state) => reader::code_view(state).into_any_element(),
        None => div().into_any_element(),
    };
    div().flex().flex_col().size_full().child(note).child(div().flex_1().min_h_0().child(source)).into_any_element()
}

/// A tree section's header band, as the sidebar's: the title, then the fold chevron at the right.
fn section_heading(id: &'static str, title: &'static str, folded: bool, on_click: impl Fn(&ClickEvent, &mut Window, &mut App) + 'static) -> Stateful<Div> {
    div()
        .id(id)
        .flex()
        .flex_none()
        .items_center()
        .justify_between()
        .h(z(34.0))
        .px(z(16.0))
        .bg(c("section_header"))
        .border_b_1()
        .border_color(c("border"))
        .text_size(z(12.5))
        .text_color(c("foreground"))
        .cursor_pointer()
        .on_click(on_click)
        .child(title)
        .child(ui::icon(if folded { Icon::ChevronRight } else { Icon::ChevronDown }, sidebar_icons::CHEVRON, c("dim")))
}

/// Whether the body opens with `title` as its first heading, which then names the document on its own.
fn starts_with_heading(body: &str, title: &str) -> bool {
    body.lines().find(|l| !l.trim().is_empty()).and_then(|l| l.strip_prefix("# ")).is_some_and(|h| h.trim() == title.trim())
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
fn no_project(projects: &Load<Projects>) -> &'static str {
    match projects {
        Load::Loading => "Loading…",
        Load::Ready(p) if p.projects.is_empty() => "No Drive projects yet. Documents agents write under the Drive folder show here.",
        _ => "Pick a project",
    }
}

/// The sidebar's machine lines. The project list is a snapshot: a machine whose link came back since then has none.
fn banners(projects: &Load<Projects>, connected: impl Fn(&str) -> bool) -> Vec<String> {
    match projects {
        Load::Ready(p) => p.unreachable.iter().filter(|(m, _)| !connected(m)).map(|(m, e)| format!("{m}: {e}")).collect(),
        Load::Failed(e) => vec![e.clone()],
        Load::Loading => Vec::new(),
    }
}

/// A machine's banner as a quiet row at the top of the sidebar's well, in the reader note's look.
fn machine_notice(line: String) -> Div {
    div()
        .flex()
        .flex_none()
        .items_center()
        .gap(z(8.0))
        .h(z(NOTE_ROW_HEIGHT))
        .px(z(16.0))
        .text_size(z(11.5))
        .text_color(c("dim"))
        .child(ui::icon(Icon::Alert, sidebar_icons::ROW_ICON, c("dim")))
        .child(div().flex_1().min_w_0().truncate().child(line))
}

/// A machine the project list said was unreachable has its link up again, so the list is out of date.
fn unreachable_came_back(projects: &Load<Projects>, connected: impl Fn(&str) -> bool) -> bool {
    matches!(projects, Load::Ready(p) if p.unreachable.iter().any(|(machine, _)| connected(machine)))
}

/// A load that failed: its error and a Retry that reads everything again.
fn failed_note(error: String, id: &'static str, cx: &mut Context<DriveView>) -> AnyElement {
    note(error)
        .flex()
        .flex_col()
        .items_start()
        .gap(z(8.0))
        .child(
            div()
                .id(id)
                .debug_selector(move || id.into())
                .px(z(10.0))
                .py(z(4.0))
                .rounded(z(6.0))
                .border_1()
                .border_color(c("border"))
                .text_color(c("foreground"))
                .cursor_pointer()
                .hover(|s| s.bg(c("hover")))
                .child("Retry")
                .on_click(cx.listener(|this, _, window, cx| this.reload(window, cx))),
        )
        .into_any_element()
}

fn note(text: impl Into<SharedString>) -> Div {
    div().p(z(16.0)).text_size(z(12.0)).text_color(c("dim")).child(text.into())
}

impl Render for DriveView {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let unreachable = banners(&self.projects, crate::daemon::machine_connected);
        let side = self
            .tree_panel(cx)
            .flex()
            .flex_col()
            // The picker row is the Code sidebar's scope row: the section header band, a bottom line, then the well to the bottom.
            .child(div().flex().flex_none().items_center().h(z(TOP_BAR_HEIGHT)).px(z(8.0)).bg(c("section_header")).border_b_1().border_color(c("border")).child(div().flex_1().min_w_0().child(self.picker.clone())))
            .child(
                div()
                    .flex()
                    .flex_col()
                    .flex_1()
                    .min_h_0()
                    .bg(c("section_body"))
                    .children(unreachable.into_iter().map(machine_notice))
                    .child(div().flex().flex_col().flex_1().min_h_0().child(self.render_tree(cx))),
            );
        div()
            .id("drive-view")
            .relative()
            .flex()
            .size_full()
            .bg(c("background"))
            .text_color(c("foreground"))
            .when(!self.tree.hidden, |d| d.child(side))
            .child(div().flex_1().min_w_0().h_full().child(self.render_reader(cx)))
            .when(self.tree.resizing.is_some(), |d| d.child(self.resize_listener(cx)))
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

    struct Fake {
        entries: Mutex<Vec<Entry>>,
        body: Mutex<String>,
        modified: Mutex<String>,
    }

    impl Backend for Fake {
        fn projects(&self) -> Result<Projects, String> {
            let project = |id: &str, machine: &str| Project { id: id.into(), machine: machine.into(), name: id.rsplit("/drive/").next().unwrap().into(), documents: 2, root: None };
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
            Ok(Document { project: project.into(), path: path.into(), kind, title: Some("Runs".into()), front_matter: None, body: self.body.lock().unwrap().clone(), modified: self.modified.lock().unwrap().clone() })
        }

        fn file(&self, _: &str, path: &str) -> Result<FileBytes, FileError> {
            Err(FileError::NotFound(path.into()))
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
        use super::reader::language_of;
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
        fail: std::sync::atomic::AtomicBool,
        entries: Mutex<Vec<Entry>>,
    }

    impl Backend for Flaky {
        fn projects(&self) -> Result<Projects, String> {
            Ok(Projects { projects: vec![Project { id: "local/drive/hay-kot/ktrlr".into(), machine: "local".into(), name: "hay-kot/ktrlr".into(), documents: 1, root: None }], unreachable: vec![] })
        }

        fn list(&self, _: &str) -> Result<Vec<Entry>, String> {
            if self.fail.load(std::sync::atomic::Ordering::SeqCst) {
                return Err("the daemon is starting".into());
            }
            Ok(self.entries.lock().unwrap().clone())
        }

        fn read(&self, project: &str, path: &str) -> Result<Document, ReadError> {
            if self.fail.load(std::sync::atomic::Ordering::SeqCst) {
                return Err(ReadError::Other("the daemon is starting".into()));
            }
            Ok(Document { project: project.into(), path: path.into(), kind: Kind::Markdown, title: Some("Plan".into()), front_matter: None, body: "# Plan\n".into(), modified: "2026-12-05T12:00:00Z".into() })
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
    }

    fn restored(cx: &mut gpui::TestAppContext, fail: bool) -> (Arc<Flaky>, gpui::Entity<DriveView>, &mut gpui::VisualTestContext) {
        cx.update(ktrlr_shell::init);
        let flaky = Arc::new(Flaky { fail: std::sync::atomic::AtomicBool::new(fail), entries: Mutex::new(vec![entry("plans/plan.md", Kind::Markdown)]) });
        let backend: Arc<dyn Backend> = flaky.clone();
        let props = json!({ "project": "local/drive/hay-kot/ktrlr", "path": "plans/plan.md" });
        let (view, cx) = cx.add_window_view(|window, cx| DriveView::new(backend, &props, window, cx));
        cx.run_until_parked();
        (flaky, view, cx)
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

    #[test]
    fn machine_banners_follow_the_live_link() {
        use super::{Load, banners, unreachable_came_back};
        let projects = Load::Ready(Projects { projects: vec![], unreachable: vec![("lab-agent-01".into(), "the transport ended".into())] });
        assert_eq!(banners(&projects, |_| false), ["lab-agent-01: the transport ended"]);
        assert!(banners(&projects, |m| m == "lab-agent-01").is_empty(), "connected again: no stale banner");
        assert!(unreachable_came_back(&projects, |m| m == "lab-agent-01"), "and the project list is read again");
        assert!(!unreachable_came_back(&projects, |_| false));
    }

    fn entry(path: &str, kind: Kind) -> Entry {
        Entry { path: path.into(), kind, title: None, modified: String::new() }
    }

    #[gpui::test]
    fn an_html_document_gets_one_web_view_until_another_document_replaces_it(cx: &mut gpui::TestAppContext) {
        cx.update(ktrlr_shell::init);
        testing::forget();
        let fake = Arc::new(Fake { entries: Mutex::new(vec![entry("a.html", Kind::Html), entry("b.html", Kind::Html), entry("c.md", Kind::Markdown)]), body: Mutex::new("<p>hi</p>".into()), modified: Mutex::new("2026-12-05T12:00:00Z".into()) });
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
        let fake = Arc::new(Fake { entries: Mutex::new(vec![entry("a.html", Kind::Html), entry("b.md", Kind::Markdown)]), body: Mutex::new("<a href=b.md>b</a>".into()), modified: Mutex::new("2026-12-05T12:00:00Z".into()) });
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
        let fake = Arc::new(Fake { entries: Mutex::new(vec![entry("plans", Kind::Dir), entry("plans/runs.md", Kind::Markdown)]), body: Mutex::new("# Runs\n".into()), modified: Mutex::new("2026-12-05T12:00:00Z".into()) });
        let backend: Arc<dyn Backend> = fake.clone();
        let (view, cx) = cx.add_window_view(|window, cx| DriveView::new(backend, &json!({}), window, cx));
        cx.run_until_parked();
        view.update(cx, |v, _| assert_eq!(v.shown(), (Some("local/drive/hay-kot/ktrlr"), None, vec!["plans".into(), "plans/runs.md".into()]), "local comes first"));

        view.update_in(cx, |v, window, cx| v.read("plans/runs.md".into(), window, cx));
        cx.run_until_parked();
        view.update(cx, |v, cx| assert_eq!((v.title().as_deref(), v.body()), (Some("Runs"), Some("# Runs\n"))));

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

    const DIAGRAMS: &str = "# Plan\n\n```mermaid\nflowchart LR\n  A-->B\n```\n\ntext\n\n```mermaid\nsequenceDiagram\n  A->>B: hi\n```\n\n```mermaid\nbad flow\n  oops\n```\n\n- item\n\n  ```mermaid\n  graph TD\n  ```\n";

    fn diagram_view(
        cx: &mut gpui::TestAppContext,
    ) -> (
        Arc<Mutex<Vec<String>>>,
        Arc<std::sync::atomic::AtomicUsize>,
        gpui::Entity<DriveView>,
        &mut gpui::VisualTestContext,
    ) {
        use super::mermaid::{RenderError, testing};
        cx.update(ktrlr_shell::init);
        let requests = Arc::new(Mutex::new(Vec::new()));
        let log = requests.clone();
        let theme = cx.update(|cx| {
            testing::install(cx, move |source| {
                log.lock().unwrap().push(source.to_owned());
                if source.starts_with("bad") {
                    Err(RenderError::Syntax {
                        message: "Parse error on line 2".into(),
                        line: Some(2),
                    })
                } else {
                    testing::tiny()
                }
            })
        });
        let fake = Arc::new(Fake {
            entries: Mutex::new(vec![entry("plan.md", Kind::Markdown)]),
            body: Mutex::new(DIAGRAMS.into()),
            modified: Mutex::new("2026-12-05T12:00:00Z".into()),
        });
        let backend: Arc<dyn Backend> = fake;
        let (view, cx) =
            cx.add_window_view(|window, cx| DriveView::new(backend, &json!({}), window, cx));
        cx.run_until_parked();
        view.update_in(cx, |v, window, cx| v.read("plan.md".into(), window, cx));
        cx.run_until_parked();
        (requests, theme, view, cx)
    }

    #[gpui::test]
    fn a_markdown_document_asks_for_each_top_level_mermaid_fence_as_it_loads(
        cx: &mut gpui::TestAppContext,
    ) {
        let (requests, _, _, _) = diagram_view(cx);
        let mut asked = requests.lock().unwrap().clone();
        asked.sort();
        assert_eq!(
            asked,
            [
                "bad flow\n  oops",
                "flowchart LR\n  A-->B",
                "sequenceDiagram\n  A->>B: hi"
            ],
            "the fence in a list item is code and is not asked for"
        );
    }

    #[gpui::test]
    fn the_reader_draws_a_card_for_a_ready_diagram_and_leaves_a_fence_in_a_list_as_code(
        cx: &mut gpui::TestAppContext,
    ) {
        let (requests, _, _, cx) = diagram_view(cx);
        for _ in 0..3 {
            cx.update(|window, cx| window.draw(cx).clear(cx));
            cx.run_until_parked();
        }
        assert!(
            cx.debug_bounds("mermaid-card").is_some(),
            "a card in the reader"
        );
        assert!(
            cx.debug_bounds("mermaid-zoom")
                .is_some_and(|b| b.size.width > gpui::px(0.0)),
            "its percent shows"
        );
        assert!(
            cx.debug_bounds("mermaid-marked-line").is_some(),
            "the refused fence marks line 2"
        );
        assert_eq!(
            requests.lock().unwrap().len(),
            3,
            "drawing asks for nothing more: the list item's fence stays code"
        );
    }

    #[gpui::test]
    fn dragging_on_a_zoomed_card_pans_it_and_selects_no_document_text(
        cx: &mut gpui::TestAppContext,
    ) {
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
        assert_ne!(
            cx.debug_bounds("mermaid-image").expect("the diagram").origin,
            before.origin,
            "the diagram moved"
        );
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
        assert_eq!(
            svgs.iter()
                .map(|(index, svg)| (*index, svg.starts_with("<svg")))
                .collect::<Vec<_>>(),
            [(0, true), (1, true)],
            "a failed one has no SVG"
        );

        theme.store(1, std::sync::atomic::Ordering::SeqCst);
        let (again, _) = view.update(cx, |v, cx| v.diagrams(cx)).unwrap();
        assert_eq!(
            again["diagrams"][0]["state"], "pending",
            "a new theme renders again"
        );
    }

    #[gpui::test]
    fn drive_diagrams_needs_a_markdown_document(cx: &mut gpui::TestAppContext) {
        cx.update(ktrlr_shell::init);
        let fake = Arc::new(Fake {
            entries: Mutex::new(vec![]),
            body: Mutex::new(String::new()),
            modified: Mutex::new(String::new()),
        });
        let backend: Arc<dyn Backend> = fake;
        let (view, cx) =
            cx.add_window_view(|window, cx| DriveView::new(backend, &json!({}), window, cx));
        cx.run_until_parked();
        assert_eq!(
            view.update(cx, |v, cx| v.diagrams(cx))
                .map(|(report, _)| report),
            Err("no Markdown document on screen".to_owned())
        );
    }

    #[gpui::test]
    fn a_documents_diagram_gives_the_props_the_full_screen_view_holds(cx: &mut gpui::TestAppContext) {
        let (_, _, view, cx) = diagram_view(cx);
        view.update(cx, |v, _| {
            assert_eq!(
                v.diagram_props(1, None),
                Ok(json!({ "project": v.project, "path": "plan.md", "index": 1, "source": "sequenceDiagram\n  A->>B: hi" }))
            );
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
    struct Shelf {
        entries: Mutex<Vec<Entry>>,
        read_error: Mutex<Option<ReadError>>,
        list_fails: std::sync::atomic::AtomicBool,
    }

    impl Backend for Shelf {
        fn projects(&self) -> Result<Projects, String> {
            Ok(Projects { projects: vec![Project { id: LOCAL.into(), machine: "local".into(), name: "hay-kot/ktrlr".into(), documents: 1, root: None }], unreachable: vec![] })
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
            Ok(Document { project: project.into(), path: path.into(), kind: Kind::Markdown, title: Some(path.into()), front_matter: None, body: "# Plan\n".into(), modified: String::new() })
        }

        fn file(&self, _: &str, path: &str) -> Result<FileBytes, FileError> {
            Err(FileError::NotFound(path.into()))
        }

        fn mkdir(&self, _: &str, _: &str) -> Result<Vec<String>, WriteError> {
            unreachable!("no test writes through Shelf")
        }

        fn move_to(&self, _: &str, _: &str, _: &str, _: bool) -> Result<Moved, WriteError> {
            unreachable!("no test writes through Shelf")
        }

        fn delete(&self, _: &str, _: &str) -> Result<(), WriteError> {
            unreachable!("no test writes through Shelf")
        }
    }

    const LOCAL: &str = "local/drive/hay-kot/ktrlr";

    type Events = Rc<std::cell::RefCell<Vec<super::DriveEvent>>>;

    /// A view on `path` of a `Shelf` that lists `entries`, and what it emitted since.
    fn shelved<'a>(cx: &'a mut gpui::TestAppContext, path: &str, entries: &[&str]) -> (Arc<Shelf>, gpui::Entity<DriveView>, Events, &'a mut gpui::VisualTestContext) {
        cx.update(ktrlr_shell::init);
        let shelf = Arc::new(Shelf { entries: Mutex::new(entries.iter().map(|p| entry(p, Kind::Markdown)).collect()), read_error: Mutex::new(None), list_fails: std::sync::atomic::AtomicBool::new(false) });
        let backend: Arc<dyn Backend> = shelf.clone();
        let props = json!({ "project": LOCAL, "path": path });
        let (view, cx) = cx.add_window_view(|window, cx| DriveView::new(backend, &props, window, cx));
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

    fn gone(events: &Events) -> Vec<(String, String)> {
        events.borrow().iter().filter_map(|e| match e {
            super::DriveEvent::Gone { project, path } => Some((project.clone(), path.clone())),
            _ => None,
        }).collect()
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
}
