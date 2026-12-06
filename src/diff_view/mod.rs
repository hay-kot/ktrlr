//! A session's diff as a pane (`{ "view": "diff", "props": { "machine", "session", "target"? } }`),
//! after Hive's Changes view: a changed-files rail beside every file in one stream, with sticky
//! file headers, syntax colors and each file's state. Review-only: no stage, unstage or commit
//! (Hayden, #26). It reads through the daemon's `diff.*` ops on the session's machine and reads
//! again on that session's `diff.changed` event, never on a timer.

pub mod card;
pub mod data;
pub mod search;
pub mod stream;

use std::collections::{HashMap, HashSet};
use std::sync::Arc;

use gpui::prelude::FluentBuilder as _;
use gpui::*;
use gpui_base::input::{InputEvent, InputState};
use gpui_base::{TextView, TextViewState};
use serde_json::{Value, json};

use crate::settings::{self, color as c, z};
use crate::ui::select::{Select, SelectEvent, SelectItem};
use crate::ui::{self, Icon, shell};
use card::CardHead;
use data::{Base, ChangedFile, Changes, Comment, CommentKind, CommentStatus, DiffSource, Dismiss, FileDiff, ReviewState, RowKind, Severity, Target, ViewedMarks};
use stream::{At, Expanded, Extras, Item, Note, Opened, Placed, RailRow, Spans};

pub const VIEW: &str = "diff";

const RAIL_WIDTH: f32 = 260.0;
const HEADER: f32 = 32.0;

/// What the view asks the window to do: the window owns the pane's props.
pub enum DiffEvent {
    /// Keep this view state in the pane's props (`target`, `split`), so the tab reopens with it.
    Keep(&'static str, Value),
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

pub struct DiffView {
    session: String,
    target: Target,
    source: Arc<dyn DiffSource>,
    changes: Option<Changes>,
    /// The last read failed; a diff read before it stays on screen.
    error: Option<String>,
    /// Each read of `diff.changes` gets a number, and answers for an older one are dropped.
    read: u64,
    loaded: HashMap<String, FileDiff>,
    /// The `WINDOW`s of files asked for during this read.
    asked: HashSet<usize>,
    /// Syntax colors by path, for the file version they were made from; None while they are made.
    spans: HashMap<String, (String, Option<Arc<Spans>>)>,
    /// Unchanged lines opened between hunks, and the gaps being read.
    expanded: Expanded,
    opening: HashSet<(String, usize)>,
    items: Vec<Item>,
    list: ListState,
    tree: bool,
    rail: bool,
    closed: HashSet<String>,
    folded: HashSet<String>,
    isolate: Option<String>,
    /// The old and new sides side by side.
    split: bool,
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
    /// Why the last review call failed; shown until the next one works.
    review_error: Option<String>,
    /// Open agent comments of the files in the diff, in the order a walk takes them. Empty outside the Branch comparison, where cards are not drawn.
    cards: Vec<CardInfo>,
    /// The Markdown of review summaries (`rv:<id>`) and comments (their id).
    markdown: HashMap<String, Entity<TextViewState>>,
    /// The card the walk is on, by its place in `cards`.
    walk: Option<usize>,
    /// The walk's card is not in the stream yet (its file is still being read): scroll to it when it is.
    walk_pending: bool,
    base_picker: Entity<Select>,
    /// The second pick: the ref a branch diff compares with, or the commit to show.
    ref_picker: Entity<Select>,
    /// The checkout's branch refs, read once when the pane opens.
    refs: Vec<String>,
    focus: FocusHandle,
    _watch: Task<()>,
    _subscriptions: Vec<Subscription>,
}

fn mono() -> SharedString {
    settings::get().font_family.clone().into()
}

fn status_color(file: &ChangedFile) -> Hsla {
    match file.letter() {
        "A" | "U" => c("git_added"),
        "D" => c("git_removed"),
        "R" | "T" => c("info"),
        _ => c("blocked"),
    }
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
        let list = ListState::new(0, ListAlignment::Top, px(800.0));
        let weak = cx.entity().downgrade();
        list.set_scroll_handler(move |event, _, cx| {
            let visible = event.visible_range.clone();
            weak.update(cx, |this, cx| {
                this.cursor = None;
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
        let search = cx.new(|cx| InputState::new(window, cx).placeholder("Search the diff"));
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
                    Base::Commit => Target { base: Base::Commit, against: None, commit: value },
                    _ => Target { base: Base::Branch, against: value, commit: None },
                };
                this.set_target(target, cx);
            }),
            // Inputs take the arrows, Enter and Esc as actions, which run before a key listener (ui::Select).
            cx.intercept_keystrokes(move |event, window, cx| {
                let Some(this) = weak.upgrade() else { return };
                let (pickers, search, body) = { let v = this.read(cx); ([v.base_picker.clone(), v.ref_picker.clone()], v.search.clone(), v.focus.clone()) };
                // Escape leaves the search: it clears the field and gives the keys back to the diff.
                if event.keystroke.key == "escape" && search.read(cx).focus_handle(cx).is_focused(window) {
                    search.update(cx, |s, cx| s.set_value("", window, cx));
                    this.update(cx, |v, cx| v.set_query(String::new(), cx));
                    body.focus(window, cx);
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
            error: None,
            read: 0,
            loaded: HashMap::new(),
            asked: HashSet::new(),
            spans: HashMap::new(),
            expanded: Expanded::new(),
            opening: HashSet::new(),
            items: Vec::new(),
            list,
            tree: true,
            rail: true,
            closed: HashSet::new(),
            folded: HashSet::new(),
            isolate: None,
            split: false,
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
            review_error: None,
            cards: Vec::new(),
            markdown: HashMap::new(),
            walk: None,
            walk_pending: false,
            base_picker,
            ref_picker,
            refs: Vec::new(),
            focus: cx.focus_handle(),
            _watch: watch,
            _subscriptions: subscriptions,
        };
        view.refresh(cx);
        view.read_reviews(cx);
        view.read_branches(cx);
        view.sync_pickers(cx);
        view
    }

    fn read_branches(&mut self, cx: &mut Context<Self>) {
        if self.session.is_empty() {
            return;
        }
        let (source, session) = (self.source.clone(), self.session.clone());
        let task = cx.background_executor().spawn(async move { source.branches(&session) });
        cx.spawn(async move |this, cx| {
            // No refs only leaves the default branch to pick; the diff itself says what failed.
            let refs = task.await.unwrap_or_default();
            this.update(cx, |this, cx| {
                this.refs = refs;
                this.sync_pickers(cx);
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
                let commits = changes.map_or(&[][..], |c| c.commits.as_slice());
                let item = |c: &data::CommitInfo| SelectItem::new(c.id.clone(), c.subject.clone()).detail(format!("{} \u{b7} {}", short_id(&c.id), c.author));
                let items = commits.iter().map(item).collect();
                let selected = self.target.commit.as_ref().map(|id| commits.iter().find(|c| &c.id == id).map(item).unwrap_or_else(|| SelectItem::new(id.clone(), short_id(id))));
                (items, selected, "HEAD".into(), None)
            }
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
        let commit = (base == Base::Commit).then(|| self.changes.as_ref().and_then(|c| c.commits.first()).map(|c| c.id.clone())).flatten();
        self.set_target(Target { base, against: None, commit }, cx);
    }

    /// Reads another comparison and tells the window to keep it with the pane.
    pub fn set_target(&mut self, target: Target, cx: &mut Context<Self>) {
        if target == self.target {
            return;
        }
        self.target = target.clone();
        // Rows of another comparison are not this one's.
        self.loaded.clear();
        self.spans.clear();
        self.expanded.clear();
        self.changes = None;
        self.rebuild(cx);
        self.sync_pickers(cx);
        cx.emit(DiffEvent::Keep("target", json!(target)));
        self.refresh(cx);
    }

    /// Reads again when the daemon reports this session's checkout changed, or after a read failed.
    fn watch(cx: &mut Context<Self>) -> Task<()> {
        let changes = crate::daemon::watch();
        cx.spawn(async move |this, cx| {
            while changes.recv().await.is_ok() {
                let alive = this.update(cx, |this, cx| {
                    // A pane restored with the window reads before the daemon is up: a failed read tries again on its next news.
                    if crate::daemon::diff_changes(&this.session) != this.seen || this.error.is_some() {
                        this.refresh(cx);
                    }
                    if crate::daemon::review_changes(&this.session) != this.reviews_seen {
                        this.on_review_changed(cx);
                    }
                });
                if alive.is_err() {
                    break;
                }
            }
        })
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
        self.seen = crate::daemon::diff_changes(&self.session);
        self.read += 1;
        let read = self.read;
        let (source, session, target) = (self.source.clone(), self.session.clone(), self.target.clone());
        let task = cx.background_executor().spawn(async move { source.changes(&session, &target) });
        cx.spawn(async move |this, cx| {
            let result = task.await;
            this.update(cx, |this, cx| this.changes_read(read, result, cx)).ok();
        })
        .detach();
        self.read_viewed(cx);
    }

    /// A daemon without `review.state` (an older machine) leaves the pane with no marks: the diff reads on.
    fn read_viewed(&mut self, cx: &mut Context<Self>) {
        let (source, session) = (self.source.clone(), self.session.clone());
        let task = cx.background_executor().spawn(async move { source.viewed(&session) });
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
        let task = cx.background_executor().spawn(async move { source.set_viewed(&session, &path, &version, on) });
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
        let mut windows: Vec<usize> = changes.files.iter().enumerate().filter(|(_, f)| self.loaded.contains_key(&f.path)).map(|(i, _)| i / stream::WINDOW).collect();
        // The file the stream starts with, which the rail's order may take from any window.
        windows.extend(stream::file_order(&changes.files, self.tree, &HashSet::new()).first().map(|f| f / stream::WINDOW));
        windows.sort_unstable();
        windows.dedup();
        self.changes = Some(changes);
        self.asked.clear();
        // The list may have changed under the index.
        self.cursor = None;
        self.sync_pickers(cx);
        self.rebuild(cx);
        for window in windows {
            self.read_window(window, cx);
        }
    }

    fn read_visible(&mut self, visible: std::ops::Range<usize>, cx: &mut Context<Self>) {
        for window in stream::windows_of(&self.items, visible) {
            self.read_window(window, cx);
        }
    }

    fn read_window(&mut self, window: usize, cx: &mut Context<Self>) {
        let paths: Vec<String> = self.files().iter().skip(window * stream::WINDOW).take(stream::WINDOW).map(|f| f.path.clone()).collect();
        if paths.is_empty() || !self.asked.insert(window) {
            return;
        }
        let read = self.read;
        let (source, session, target) = (self.source.clone(), self.session.clone(), self.target.clone());
        let task = cx.background_executor().spawn(async move {
            let result = source.files(&session, &target, &paths);
            (paths, result)
        });
        cx.spawn(async move |this, cx| {
            let (paths, result) = task.await;
            this.update(cx, |this, cx| this.files_read(read, paths, result, cx)).ok();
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

    /// Colors the files whose version has none yet, off the UI thread.
    fn highlight(&mut self, cx: &mut Context<Self>) {
        let todo: Vec<FileDiff> = self.loaded.values().filter(|f| f.state == "text" && self.spans.get(&f.path).is_none_or(|(v, _)| *v != f.version)).cloned().collect();
        if todo.is_empty() {
            return;
        }
        for file in &todo {
            self.spans.insert(file.path.clone(), (file.version.clone(), None));
        }
        let styles = ktrlr_shell::SyntaxStyles(crate::drive_view::reader::syntax_colors());
        let task = cx.background_executor().spawn(async move { todo.into_iter().map(|f| { let spans = stream::highlight(&f, &styles); (f.path, f.version, spans) }).collect::<Vec<_>>() });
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
        let top = self.list.logical_scroll_top();
        let anchor = self.items.get(top.item_ix).map(|item| (item.clone(), self.path_of(item.file()).map(str::to_owned)));
        let empty = HashMap::new();
        // A file viewed at its current version folds once, when the stream first sees it so (a mark read from the daemon).
        let newly: Vec<(String, String)> = self.files().iter().filter(|f| self.is_viewed(&f.path)).filter_map(|f| Some((f.path.clone(), self.viewed.get(&f.path)?.clone()))).filter(|key| !self.folded_for.contains(key)).collect();
        for (path, version) in newly {
            self.folded.insert(path.clone());
            self.folded_for.insert((path, version));
        }
        let order = stream::file_order(self.files(), self.tree, &self.hidden());
        let (cards, placed) = self.arrange_cards(&order);
        self.cards = cards;
        self.sync_markdown(cx);
        let extras = Extras { overview: self.reviews.as_ref().map_or(0, |r| r.open.len()), cards: placed };
        let changes = self.changes.as_ref();
        let files = changes.map_or(&[][..], |c| c.files.as_slice());
        let items = stream::items_with(files, &order, if changes.is_some() { &self.loaded } else { &empty }, &self.expanded, &self.folded, self.isolate.as_deref(), self.split, &extras);
        let place = anchor.and_then(|(item, path)| {
            let file = files.iter().position(|f| Some(&f.path) == path.as_ref())?;
            match items.iter().position(|i| i.file() == file && i.same_line(&item)) {
                Some(ix) => Some(ListOffset { item_ix: ix, offset_in_item: top.offset_in_item }),
                None => items.iter().position(|i| *i == Item::Header(file)).map(|ix| ListOffset { item_ix: ix, offset_in_item: px(0.0) }),
            }
        });
        self.items = items;
        self.list.reset(self.items.len());
        if let Some(place) = place {
            self.list.scroll_to(place);
        }
        self.find_matches();
        self.keep_walk();
        if self.walk_pending {
            self.scroll_to_walk();
        }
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
            let rows: Option<Vec<&data::Row>> = self.loaded.get(&files[file].path).filter(|d| d.state == "text").map(|d| d.hunks.iter().flat_map(|h| h.rows.iter()).collect());
            let (at, outdated) = match (comment.kind, &rows) {
                (CommentKind::File, _) => (Some(At::Header), false),
                (_, None) => (None, false),
                (_, Some(rows)) => {
                    let (side, line) = comment.end();
                    let fresh = data::span_quote(rows, comment.start(), comment.end()).is_some_and(|quote| quote == comment.quote);
                    let anchored = rows.iter().any(|row| match side {
                        data::Side::Additions => row.new_line == line,
                        data::Side::Deletions => row.old_line == line,
                    });
                    (Some(if anchored { At::Line(side, line) } else { At::Header }), !fresh)
                }
            };
            if let Some(at) = at {
                placed.push(Placed { file, at, card: cards.len() });
            }
            let author = if review.author.is_empty() { review.agent.clone() } else { review.author.clone() };
            cards.push(CardInfo { comment: comment.clone(), author, agent: review.agent.clone(), outdated });
        }
        (cards, placed)
    }

    /// Keeps a Markdown state for each summary and comment on screen and drops the ones that left.
    fn sync_markdown(&mut self, cx: &mut Context<Self>) {
        let mut wanted: Vec<(String, String)> = Vec::new();
        for review in self.reviews.iter().flat_map(|r| &r.open) {
            wanted.push((format!("rv:{}", review.id), review.summary.clone()));
        }
        wanted.extend(self.cards.iter().map(|card| (card.comment.id.clone(), card.comment.text.clone())));
        self.markdown.retain(|key, _| wanted.iter().any(|(k, _)| k == key));
        for (key, text) in wanted {
            self.markdown.entry(key).or_insert_with(|| crate::drive_view::reader::state(&text, cx));
        }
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
        // A search looks in every file, so the files not read yet are read now.
        if !self.query.is_empty() {
            for window in 0..self.files().len().div_ceil(stream::WINDOW) {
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

    /// The search marks on one side of an item: (range, is the match shown).
    fn marks_of(&self, item: usize, side: u8) -> Vec<(std::ops::Range<usize>, bool)> {
        self.marks.get(&item).into_iter().flatten().filter_map(|&i| self.matches.get(i).filter(|m| m.side == side).map(|m| (m.range.clone(), self.current == Some(i)))).collect()
    }

    fn path_of(&self, file: usize) -> Option<&str> {
        self.files().get(file).map(|f| f.path.as_str())
    }

    /// The file at the top of the stream: the sticky header's. The Overview above the files has none.
    fn current_file(&self) -> Option<usize> {
        self.items.get(self.list.logical_scroll_top().item_ix).filter(|item| !matches!(item, Item::Overview(_))).map(Item::file)
    }

    /// The file the keys act on and the rail marks: where they last went, else the one at the top.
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
        if self.isolate.is_some() && self.isolate.as_deref() != Some(path.as_str()) {
            self.isolate = Some(path);
            self.rebuild(cx);
        }
        self.read_window(file / stream::WINDOW, cx);
        self.cursor = Some(file);
        if let Some(ix) = self.items.iter().position(|i| *i == Item::Header(file)) {
            self.list.scroll_to(ListOffset { item_ix: ix, offset_in_item: px(0.0) });
        }
        cx.notify();
    }

    /// Reads the unchanged lines of a gap: a gap between hunks whole, the end of a file a step at a time.
    pub fn expand(&mut self, file: usize, gap: usize, cx: &mut Context<Self>) {
        let Some(path) = self.path_of(file).map(str::to_owned) else { return };
        let Some(diff) = self.loaded.get(&path) else { return };
        let key = (path.clone(), gap);
        let Some((from, to)) = stream::gap_lines(&diff.hunks, gap, self.expanded.get(&key)) else { return };
        if !self.opening.insert(key.clone()) {
            return;
        }
        let last = gap == diff.hunks.len();
        let (read, source, session, target) = (self.read, self.source.clone(), self.session.clone(), self.target.clone());
        let styles = ktrlr_shell::SyntaxStyles(crate::drive_view::reader::syntax_colors());
        let task = cx.background_executor().spawn(async move {
            source.context(&session, &target, &path, from, to).map(|rows| {
                let spans = stream::highlight_rows(&path, &rows, &styles);
                (rows, spans)
            })
        });
        cx.spawn(async move |this, cx| {
            let result = task.await;
            this.update(cx, |this, cx| {
                this.opening.remove(&key);
                if read != this.read {
                    return;
                }
                match result {
                    Ok((rows, spans)) => {
                        let asked = (to - from + 1) as usize;
                        let opened = this.expanded.entry(key).or_insert_with(Opened::default);
                        opened.complete = !last || rows.len() < asked;
                        opened.rows.extend(rows);
                        opened.spans.extend(spans);
                    }
                    Err(e) => this.error = Some(e),
                }
                this.rebuild(cx);
            })
            .ok();
        })
        .detach();
    }

    fn scroll_to_item(&mut self, ix: usize) {
        self.list.scroll_to(ListOffset { item_ix: ix, offset_in_item: px(0.0) });
        // The sticky header covers the top of the stream: a hunk lands just below it.
        if !matches!(self.items.get(ix), Some(Item::Header(_))) {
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

    /// Steps through the branch's commits (newest first): `by` 1 goes back in history. Off a
    /// commit, the newest one.
    fn step_commit(&mut self, by: isize, cx: &mut Context<Self>) {
        let Some(commits) = self.changes.as_ref().map(|c| c.commits.clone()).filter(|c| !c.is_empty()) else { return };
        let at = match (&self.target.base, &self.target.commit) {
            (Base::Commit, Some(id)) => commits.iter().position(|c| &c.id == id).map_or(0, |i| (i as isize + by).clamp(0, commits.len() as isize - 1) as usize),
            (Base::Commit, None) => (by.max(0) as usize).min(commits.len() - 1),
            _ => 0,
        };
        self.set_target(Target { base: Base::Commit, against: None, commit: Some(commits[at].id.clone()) }, cx);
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
        let read = self.review_read;
        let (source, session) = (self.source.clone(), self.session.clone());
        let task = cx.background_executor().spawn(async move { source.state(&session) });
        cx.spawn(async move |this, cx| {
            let result = task.await;
            this.update(cx, |this, cx| {
                if read == this.review_read
                    && let Ok(state) = result
                {
                    this.apply_state(state, cx);
                }
            })
            .ok();
        })
        .detach();
    }

    /// Takes the daemon's word on the reviews. A review the person has not looked at is marked seen: the pane is open on it.
    fn apply_state(&mut self, state: ReviewState, cx: &mut Context<Self>) {
        let unseen = state.unseen;
        self.reviews = Some(state);
        self.rebuild(cx);
        if unseen {
            let (source, session) = (self.source.clone(), self.session.clone());
            cx.background_executor().spawn(async move { source.seen(&session) }).detach();
        }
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
        let task = cx.background_executor().spawn(async move { source.dismiss(&session, target) });
        cx.spawn(async move |this, cx| {
            let result = task.await;
            this.update(cx, |this, cx| match result {
                Ok(state) => {
                    this.review_error = None;
                    this.apply_state(state, cx);
                }
                Err(e) => {
                    this.review_error = Some(e);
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
            self.read_window(file / stream::WINDOW, cx);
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
                Item::Header(_) | Item::Overview(_) | Item::Gap(_) => break,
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

    fn show_overview(&mut self, cx: &mut Context<Self>) {
        self.cursor = None;
        self.list.scroll_to(ListOffset { item_ix: 0, offset_in_item: px(0.0) });
        cx.notify();
    }

    /// Runs a `diff.*` command on this view, as a key or `ktrlr do` asked.
    pub fn act(&mut self, name: &str, args: &Value, window: &mut Window, cx: &mut Context<Self>) -> Result<Value, String> {
        match name {
            "diff.next_file" => self.step_file(1, cx),
            "diff.prev_file" => self.step_file(-1, cx),
            // While a walk is on, n goes to the next comment, as in Hive.
            "diff.next_hunk" if self.walk.is_some() => self.step_walk(1, cx),
            "diff.next_hunk" => self.step_hunk(1, cx),
            "diff.prev_hunk" => self.step_hunk(-1, cx),
            "diff.prev_commit" => self.step_commit(1, cx),
            "diff.next_commit" => self.step_commit(-1, cx),
            "diff.isolate" => self.toggle_isolate(cx),
            "diff.overview" => self.show_overview(cx),
            "diff.walk" => self.start_walk(cx)?,
            "diff.next_comment" => self.step_walk(1, cx),
            "diff.prev_comment" => self.step_walk(-1, cx),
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
                self.rail = !self.rail;
                cx.notify();
            }
            "diff.split" => self.toggle_split(cx),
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
                self.set_target(Target { base, against: text("against").filter(|_| base == Base::Branch), commit: text("commit").filter(|_| base == Base::Commit) }, cx);
            }
            other => return Err(format!("no diff command {other:?}")),
        }
        Ok(json!({ "target": self.target, "isolate": self.isolate, "split": self.split, "file": self.key_file().and_then(|f| self.path_of(f)), "matches": self.matches.len(), "match": self.current.map(|i| i + 1), "viewed": self.viewed_paths().len(), "hide_viewed": self.hide_viewed, "walk": self.walk.map(|at| at + 1), "comments": self.cards.len() }))
    }

    fn markdown(&self, key: &str) -> AnyElement {
        match self.markdown.get(key) {
            Some(state) => TextView::new(state).text_size(z(13.0)).into_any_element(),
            None => div().into_any_element(),
        }
    }

    /// One open review above the files; the first also has the Overview's heading.
    fn overview(&self, i: usize, cx: &mut Context<Self>) -> Div {
        let Some(review) = self.reviews.as_ref().and_then(|r| r.open.get(i)) else { return div() };
        let branch = self.shows_branch();
        let files = self.files();
        let comments: Vec<&Comment> = review.open_comments().collect();
        let by_severity = |severity: Severity| comments.iter().filter(|c| c.severity.unwrap_or_default() == severity).count();
        let mut touched: Vec<(&str, usize)> = Vec::new();
        for path in comments.iter().filter_map(|c| c.path.as_deref()) {
            match touched.iter_mut().find(|(p, _)| *p == path) {
                Some((_, n)) => *n += 1,
                None => touched.push((path, 1)),
            }
        }
        let review_id = review.id.clone();
        let heading = (i == 0).then(|| {
            let (added, removed) = files.iter().fold((0u32, 0u32), |(a, d), f| (a + f.additions, d + f.deletions));
            let changes = self.changes.as_ref();
            let against = changes.map(|c| c.resolved.against.as_deref().map(short_ref).filter(|a| !a.is_empty()).unwrap_or_else(|| c.default_branch.clone())).unwrap_or_default();
            let can_walk = branch && !self.cards.is_empty();
            div()
                .flex()
                .flex_col()
                .gap(z(8.0))
                .child(
                    div()
                        .flex()
                        .items_center()
                        .gap(z(10.0))
                        .child(div().text_size(z(15.0)).font_weight(FontWeight::SEMIBOLD).child("Overview"))
                        .child(
                            div()
                                .flex_1()
                                .min_w_0()
                                .truncate()
                                .text_size(z(12.0))
                                .text_color(c("dim"))
                                .child(format!("{} into {against} \u{b7} {} \u{b7} +{added} -{removed}", changes.map_or("", |c| c.branch.as_str()), if files.len() == 1 { "1 file".to_owned() } else { format!("{} files", files.len()) })),
                        )
                        .child(
                            div()
                                .id("diff-walk-start")
                                .flex_none()
                                .when(!can_walk, |d| d.opacity(0.5).tooltip(|_, cx| cx.new(|_| ui::Tip("Comments are walked in place, against the branch".into())).into()))
                                .child(ui::Button::new("diff-walk", "Walk", ui::ButtonKind::Secondary).kbd("w").disabled(!can_walk).on_click(cx.listener(|this, _, _, cx| {
                                    this.start_walk(cx).ok();
                                }))),
                        ),
                )
                .when(!branch, |d| d.child(div().text_size(z(12.5)).text_color(c("muted")).child("Agents reviewed the branch against its base. Switch to the Branch comparison to see their comments in place.")))
        });
        div()
            .flex()
            .flex_col()
            .gap(z(10.0))
            .px(z(16.0))
            .pt(z(if i == 0 { 14.0 } else { 4.0 }))
            .pb(z(12.0))
            .border_b_1()
            .border_color(c("border"))
            .children(heading)
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap(z(8.0))
                    .child(card::agent_mark(&review.agent))
                    .child(div().flex_none().font_weight(FontWeight::MEDIUM).text_size(z(13.0)).child(if review.author.is_empty() { review.agent.clone() } else { review.author.clone() }))
                    .child(div().flex_1().min_w_0().truncate().text_size(z(12.0)).text_color(c("dim")).child(format!("reviewed {} \u{b7} {}", ui::ago_long(&review.created_at), short_id(&review.head))))
                    .children(Severity::ALL.into_iter().filter(|s| by_severity(*s) > 0).map(|s| card::severity_pill(s, s.count_label(by_severity(s)))))
                    .child(card::dismiss_button(("diff-review-dismiss", i), cx.listener(move |this, _, _, cx| this.dismiss(Dismiss::Review(review_id.clone()), cx)))),
            )
            .when(!review.summary.is_empty(), |d| d.child(self.markdown(&format!("rv:{}", review.id))))
            .when(!touched.is_empty(), |d| {
                d.child(div().flex().flex_wrap().gap_x(z(12.0)).gap_y(z(4.0)).font_family(mono()).text_size(z(11.5)).children(touched.into_iter().map(|(path, n)| {
                    let file = files.iter().position(|f| f.path == path);
                    div()
                        .id(SharedString::from(format!("diff-touched-{i}-{path}")))
                        .text_color(c("muted"))
                        .when_some(file, |d, file| d.cursor_pointer().hover(|s| s.text_color(c("foreground"))).on_click(cx.listener(move |this, _, _, cx| this.reveal(file, cx))))
                        .child(format!("{path} ({n})"))
                })))
            })
    }

    /// An agent comment's card, under the row it ends on.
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
        let dismiss = card::dismiss_button(SharedString::from(format!("{id}-dismiss")), cx.listener(move |this, _, _, cx| this.dismiss(Dismiss::Comment(id.clone()), cx)));
        div().w_full().child(card::card(head, self.markdown(&info.comment.id), vec![dismiss]))
    }

    /// The walk's bar: where it is, what the comment is, and its keys. It floats over the stream's bottom edge, so it moves nothing.
    fn walk_bar(&self, at: usize, cx: &mut Context<Self>) -> Div {
        let Some(info) = self.cards.get(at) else { return div() };
        let file = info.comment.path.as_deref().map(|p| p.rsplit('/').next().unwrap_or(p)).unwrap_or_default();
        let key = |keys: &'static str| crate::ui::button::kbd(keys, c("muted"), c("chip"));
        let text_button = |id: &'static str, label: &'static str, keys: &'static str| div().id(id).flex().flex_none().items_center().gap(z(5.0)).h(z(24.0)).px(z(8.0)).rounded(z(6.0)).cursor_pointer().text_size(z(12.0)).hover(|s| s.bg(c("hover"))).child(label).child(key(keys));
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
                .rounded(z(8.0))
                .border_1()
                .border_color(c("border"))
                .bg(c("raised"))
                .text_size(z(12.0))
                .child(div().flex_none().text_color(c("dim")).child(format!("Comment {} of {}", at + 1, self.cards.len())))
                .child(div().flex().flex_none().items_center().gap(z(5.0)).font_weight(FontWeight::MEDIUM).child(card::agent_mark(&info.agent)).child(info.author.clone()))
                .child(div().min_w_0().truncate().font_family(mono()).text_size(z(11.5)).text_color(c("dim")).child(format!("{file} {}", info.comment.lines_label())))
                .child(ui::icon_button("diff-walk-prev", Icon::ChevronLeft, false).tooltip(|_, cx| cx.new(|_| ui::Tip("Previous comment (p)".into())).into()).on_click(cx.listener(|this, _, _, cx| this.step_walk(-1, cx))))
                .child(ui::icon_button("diff-walk-next", Icon::ChevronRight, false).tooltip(|_, cx| cx.new(|_| ui::Tip("Next comment (n)".into())).into()).on_click(cx.listener(|this, _, _, cx| this.step_walk(1, cx))))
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
        let Some(item) = self.items.get(ix).cloned() else { return div().into_any_element() };
        if let Item::Overview(i) = item {
            return div().w_full().child(self.overview(i, cx)).into_any_element();
        }
        let Some(file) = self.files().get(item.file()).cloned() else { return div().into_any_element() };
        // A list item is as wide as its content unless told otherwise, and row tints must reach the edge.
        div().w_full().child(match item {
            Item::Header(f) => self.file_header("diff-file", f, &file, cx).into_any_element(),
            Item::Gap(_) => div().h(z(12.0)).into_any_element(),
            Item::Note(_, note) => note_row(&note).into_any_element(),
            Item::Card(_, card) => self.agent_card(card, cx).into_any_element(),
            Item::Overview(_) => div().into_any_element(),
            Item::Hunk(_, h) => {
                let header = self.loaded.get(&file.path).and_then(|d| d.hunks.get(h)).map(|h| h.header.clone()).unwrap_or_default();
                div()
                    .flex()
                    .items_center()
                    .h(z(24.0))
                    .px(z(12.0))
                    .bg(c("diff_hunk"))
                    .font_family(mono())
                    .text_size(z(11.5))
                    .text_color(c("dim"))
                    .child(div().truncate().child(header))
                    .into_any_element()
            }
            Item::Expand(f, gap) => self.expand_row(f, gap, &file, cx).into_any_element(),
            Item::Opened(_, gap, i) => {
                let Some(opened) = self.expanded.get(&(file.path.clone(), gap)) else { return div().into_any_element() };
                let Some(row) = opened.rows.get(i) else { return div().into_any_element() };
                let spans = marked(opened.spans.get(i).cloned().unwrap_or_default(), &self.marks_of(ix, 0));
                if self.split { split_row(Some((row, spans.clone())), Some((row, spans))) } else { diff_row(row, spans) }.into_any_element()
            }
            Item::Row(_, h, r) => {
                let Some(row) = self.loaded.get(&file.path).and_then(|d| d.hunks.get(h)).and_then(|h| h.rows.get(r)) else { return div().into_any_element() };
                diff_row(row, marked(self.row_spans(&file.path, h, r), &self.marks_of(ix, 0))).into_any_element()
            }
            Item::Pair(_, h, old, new) => {
                let rows = self.loaded.get(&file.path).and_then(|d| d.hunks.get(h)).map(|h| &h.rows);
                // A row on both sides was searched once, as side 0.
                let side = |r: Option<usize>, s: u8| r.and_then(|r| Some((rows?.get(r)?, marked(self.row_spans(&file.path, h, r), &self.marks_of(ix, if old == new { 0 } else { s })))));
                split_row(side(old, 0), side(new, 1)).into_any_element()
            }
        })
        .into_any_element()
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
            .child(ui::icon(if open { Icon::ChevronDown } else { Icon::ChevronRight }, 12.0, c("dim")))
            .child(div().flex_none().w(z(12.0)).text_center().font_family(mono()).font_weight(FontWeight::SEMIBOLD).text_size(z(12.5)).text_color(status_color(file)).child(file.letter()))
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .truncate()
                    .font_family(mono())
                    .text_size(z(12.5))
                    .when_some(file.old_path.clone(), |d, old| d.child(span_dim(format!("{old} \u{2192} "))))
                    .child(file.path.clone()),
            )
            .child(counts(file, 12.0))
            .child(self.viewed_box(f, &file.path, cx))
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
            .text_size(z(12.0))
            .text_color(c("muted"))
            .when(!ready, |d| d.opacity(0.4))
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
        let label = match lines {
            _ if last => format!("Show {} more lines", stream::MORE_LINES),
            Some((from, to)) if to == from => "Show 1 unchanged line".to_owned(),
            Some((from, to)) => format!("Show {} unchanged lines", to - from + 1),
            None => String::new(),
        };
        let busy = self.opening.contains(&(file.path.clone(), gap));
        div()
            .id(("diff-expand", f * 10_000 + gap))
            .debug_selector(move || format!("diff-expand-{f}-{gap}"))
            .flex()
            .items_center()
            .gap(z(8.0))
            .h(z(24.0))
            .px(z(12.0))
            .bg(c("diff_hunk"))
            .text_size(z(12.0))
            .text_color(c("dim"))
            .when(busy, |d| d.opacity(0.5))
            .when(!busy, |d| d.cursor_pointer().hover(|s| s.text_color(c("foreground"))).on_click(cx.listener(move |this, _, _, cx| this.expand(f, gap, cx))))
            .child(ui::icon(Icon::Expand, 12.0, c("dim")))
            .child(label)
    }

    fn toolbar(&self, cx: &mut Context<Self>) -> Div {
        let files = self.files();
        let (added, removed) = files.iter().fold((0u32, 0u32), |(a, d), f| (a + f.additions, d + f.deletions));
        let fallback = self.changes.as_ref().and_then(|c| c.fallback.clone());
        div()
            .flex()
            .flex_none()
            .items_center()
            .gap(z(10.0))
            .h(z(shell::BAR))
            .px(z(10.0))
            .border_b_1()
            .border_color(c("border"))
            .child(ui::icon_button("diff-rail", Icon::Sidebar, self.rail).tooltip(|_, cx| cx.new(|_| ui::Tip("Changed files".into())).into()).on_click(cx.listener(|this, _, _, cx| {
                this.rail = !this.rail;
                cx.notify();
            })))
            .child(div().flex_none().w(z(150.0)).child(self.base_picker.clone()))
            .child(div().flex_none().w(z(240.0)).child(self.ref_picker.clone()))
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
            .when(self.changes.is_some(), |d| {
                d.child(div().flex_none().text_size(z(12.0)).text_color(c("dim")).child(if files.len() == 1 { "1 file".to_owned() } else { format!("{} files", files.len()) }))
                    .child(div().flex().flex_none().gap(z(6.0)).font_family(mono()).text_size(z(12.0)).child(div().text_color(c("git_added")).child(format!("+{added}"))).child(div().text_color(c("git_removed")).child(format!("-{removed}"))))
            })
            .child(
                ui::segmented()
                    .child(ui::segment("diff-unified", "Unified", None, !self.split).on_click(cx.listener(|this, _, _, cx| {
                        if this.split {
                            this.toggle_split(cx);
                        }
                    })))
                    .child(ui::segment("diff-split", "Split", None, self.split).on_click(cx.listener(|this, _, _, cx| {
                        if !this.split {
                            this.toggle_split(cx);
                        }
                    }))),
            )
            .child(
                ui::segmented()
                    .child(ui::segment("diff-tree", "Tree", None, self.tree).on_click(cx.listener(|this, _, _, cx| {
                        this.tree = true;
                        this.rebuild(cx);
                    })))
                    .child(ui::segment("diff-flat", "Flat", None, !self.tree).on_click(cx.listener(|this, _, _, cx| {
                        this.tree = false;
                        this.rebuild(cx);
                    }))),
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
        // It gives way first when the pane is narrow: the pickers and the toggles keep their size.
        div()
            .w(z(240.0))
            .min_w(z(120.0))
            .child(ui::search_field(&self.search).child(div().flex_none().text_size(z(11.5)).text_color(c("dim")).child(count)))
    }

    fn rail(&self, cx: &mut Context<Self>) -> Stateful<Div> {
        let files = self.files();
        let current = self.key_file();
        let rows = stream::rail_rows(files, self.tree, &self.closed, &self.hidden());
        let viewed = files.iter().filter(|f| self.is_viewed(&f.path)).count();
        let hide = self.hide_viewed;
        // A fixed last row: the count and Hide viewed stay where they are with or without marks.
        let footer = div()
            .id("diff-hide-viewed")
            .debug_selector(|| "diff-hide-viewed".to_owned())
            .flex()
            .flex_none()
            .items_center()
            .gap(z(8.0))
            .h(z(32.0))
            .px(z(10.0))
            .border_t_1()
            .border_color(c("border"))
            .text_size(z(12.0))
            .text_color(c("muted"))
            .cursor_pointer()
            .on_click(cx.listener(|this, _, _, cx| this.toggle_hide_viewed(cx)))
            .child(div().flex_1().child(format!("{viewed} of {} viewed", files.len())))
            .child(ui::filter::checkbox(hide))
            .child("Hide viewed");
        let rows = div()
            .id("diff-rail-rows")
            .flex()
            .flex_col()
            .flex_1()
            .min_h_0()
            .py(z(4.0))
            .overflow_y_scroll()
            .text_size(z(12.5))
            .children(rows.into_iter().enumerate().map(|(i, row)| match row {
                RailRow::Dir { key, label, depth, open } => div()
                    .id(("diff-dir", i))
                    .flex()
                    .flex_none()
                    .items_center()
                    .gap(z(6.0))
                    .h(z(26.0))
                    .pl(z(10.0 + 14.0 * depth as f32))
                    .pr(z(10.0))
                    .text_color(c("muted"))
                    .cursor_pointer()
                    .hover(|s| s.bg(c("row_step")))
                    .on_click(cx.listener(move |this, _, _, cx| {
                        if !this.closed.remove(&key) {
                            this.closed.insert(key.clone());
                        }
                        cx.notify();
                    }))
                    .child(ui::icon(if open { Icon::ChevronDown } else { Icon::ChevronRight }, 12.0, c("dim")))
                    .child(ui::icon(Icon::Folder, 14.0, c("dim")))
                    .child(div().min_w_0().truncate().child(label)),
                RailRow::File { file, depth } => {
                    let f = &files[file];
                    let name = if self.tree { f.path.rsplit('/').next().unwrap_or(&f.path).to_owned() } else { f.path.clone() };
                    let row = div()
                        .id(("diff-rail", file))
                        .debug_selector(move || format!("diff-rail-{file}"))
                        .flex()
                        .flex_none()
                        .items_center()
                        .gap(z(6.0))
                        .h(z(26.0))
                        // A file sits where a folder's chevron would, so names line up under their folder's.
                        .pl(z(10.0 + 14.0 * depth as f32 + if self.tree { 18.0 } else { 0.0 }))
                        .pr(z(10.0))
                        .cursor_pointer()
                        .on_click(cx.listener(move |this, _, _, cx| this.reveal(file, cx)))
                        .child(if self.is_viewed(&f.path) { ui::icon(Icon::Check, 14.0, c("accent")) } else { ui::icon(Icon::Document, 14.0, c("dim")) })
                        .child(div().flex_1().min_w_0().truncate().when(self.is_viewed(&f.path), |d| d.text_color(c("dim"))).child(name))
                        .child(counts(f, 11.5))
                        .child(div().flex_none().w(z(12.0)).text_center().font_family(mono()).font_weight(FontWeight::SEMIBOLD).text_size(z(11.5)).text_color(status_color(f)).child(f.letter()));
                    if current == Some(file) { ui::quiet_selection(row) } else { row.hover(|s| s.bg(c("row_step"))) }
                }
            }));
        div().id("diff-rail").flex().flex_col().flex_none().w(z(RAIL_WIDTH)).h_full().border_r_1().border_color(c("border")).child(rows).child(footer)
    }

    fn body(&mut self, cx: &mut Context<Self>) -> AnyElement {
        let message = |text: String| div().flex_1().flex().items_center().justify_center().text_size(z(13.0)).text_color(c("dim")).child(text).into_any_element();
        let Some(changes) = &self.changes else {
            return message(self.error.clone().unwrap_or_else(|| "Reading the changes\u{2026}".into()));
        };
        if let Some(why) = &changes.unavailable {
            return message(why.clone());
        }
        if changes.files.is_empty() {
            return message(format!("No changes: {}.", target_label(changes).to_lowercase()));
        }
        let sticky = self.current_file().and_then(|f| Some((f, self.files().get(f)?.clone()))).map(|(f, file)| self.file_header("diff-sticky", f, &file, cx));
        let error = self.error.clone().map(|e| format!("Couldn't read the changes again: {e}")).or_else(|| self.viewed_error.clone().map(|e| format!("Couldn't save the viewed mark: {e}")));
        div()
            .flex_1()
            .min_w_0()
            .h_full()
            .flex()
            .flex_col()
            .when_some(error, |d, e| d.child(div().flex_none().px(z(12.0)).py(z(6.0)).text_size(z(12.0)).text_color(ui::danger()).child(e)))
            .when_some(self.review_error.clone(), |d, e| d.child(div().flex_none().px(z(12.0)).py(z(6.0)).text_size(z(12.0)).text_color(ui::danger()).child(format!("Couldn't dismiss: {e}"))))
            .child(
                div()
                    .relative()
                    .flex_1()
                    .min_h_0()
                    .child(list(self.list.clone(), cx.processor(|this, ix, window, cx| this.render_item(ix, window, cx))).size_full())
                    .when_some(sticky, |d, header| d.child(div().absolute().top_0().left_0().right_0().child(header)))
                    .children(self.walk.map(|at| self.walk_bar(at, cx))),
            )
            .into_any_element()
    }
}

fn span_dim(text: String) -> Div {
    div().text_color(c("dim")).child(text)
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
    div().px(z(16.0)).py(z(10.0)).text_size(z(12.5)).text_color(tone).child(note.text())
}

fn line_number(n: u32) -> Div {
    div().flex_none().w(z(44.0)).pr(z(8.0)).text_right().text_color(c("dim")).when(n > 0, |d| d.child(n.to_string()))
}

/// Syntax colors with the search marks laid over them as a background.
fn marked(spans: Vec<(std::ops::Range<usize>, HighlightStyle)>, marks: &[(std::ops::Range<usize>, bool)]) -> Vec<(std::ops::Range<usize>, HighlightStyle)> {
    if marks.is_empty() {
        return spans;
    }
    let marks = marks.iter().map(|(range, shown)| (range.clone(), HighlightStyle { background_color: Some(c(if *shown { "search_match_current" } else { "search_match" })), ..HighlightStyle::default() }));
    combine_highlights(spans, marks).collect()
}

fn row_tint(kind: RowKind) -> (Option<Hsla>, &'static str) {
    match kind {
        RowKind::Addition => (Some(c("diff_added_bg")), "+"),
        RowKind::Deletion => (Some(c("diff_removed_bg")), "-"),
        RowKind::Context => (None, " "),
    }
}

/// One side of a split row: its line number, marker and text, or an empty side where the other
/// side has a line with nothing across from it.
fn split_side(side: Option<(&data::Row, Vec<(std::ops::Range<usize>, HighlightStyle)>)>, new_side: bool) -> Div {
    let half = div().flex().w_1_2().min_w_0().when(new_side, |d| d.border_l_1().border_color(c("border")));
    let Some((row, spans)) = side else { return half.bg(c("raised")) };
    let (bg, marker) = row_tint(row.kind);
    half.when_some(bg, |d, bg| d.bg(bg))
        .child(line_number(if new_side { row.new_line } else { row.old_line }))
        .child(div().flex_none().w(z(16.0)).text_color(c("dim")).child(marker))
        .child(div().flex_1().min_w_0().pr(z(12.0)).whitespace_normal().child(StyledText::new(stream::shown_text(&row.text)).with_highlights(spans)))
}

type SideRow<'a> = Option<(&'a data::Row, Vec<(std::ops::Range<usize>, HighlightStyle)>)>;

fn split_row(old: SideRow, new: SideRow) -> Div {
    div().flex().min_h(z(20.0)).font_family(mono()).text_size(z(12.0)).line_height(z(20.0)).child(split_side(old, false)).child(split_side(new, true))
}

fn diff_row(row: &data::Row, spans: Vec<(std::ops::Range<usize>, HighlightStyle)>) -> Div {
    let (bg, marker) = row_tint(row.kind);
    let text = stream::shown_text(&row.text);
    div()
        .flex()
        .min_h(z(20.0))
        .font_family(mono())
        .text_size(z(12.0))
        .line_height(z(20.0))
        .when_some(bg, |d, bg| d.bg(bg))
        .child(line_number(row.old_line))
        .child(line_number(row.new_line))
        .child(div().flex_none().w(z(16.0)).text_color(c("dim")).child(marker))
        .child(div().flex_1().min_w_0().pr(z(12.0)).whitespace_normal().child(StyledText::new(text).with_highlights(spans)))
}

impl Focusable for DiffView {
    fn focus_handle(&self, _: &App) -> FocusHandle {
        self.focus.clone()
    }
}

impl Render for DiffView {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let shows_rail = self.rail && self.changes.as_ref().is_some_and(|c| c.unavailable.is_none() && !c.files.is_empty());
        let rail = shows_rail.then(|| self.rail(cx));
        let body = self.body(cx);
        let mut keys = KeyContext::default();
        keys.add("View");
        keys.set("view", VIEW);
        div()
            .id("diff-view")
            .size_full()
            .flex()
            .flex_col()
            .bg(c("surface"))
            .text_color(c("foreground"))
            .font_family(settings::get().ui_font_family.clone())
            .child(self.toolbar(cx))
            .child(
                // The keys live on the rail and stream, not the toolbar: typing in a picker's search must not move the diff.
                div()
                    .id("diff-body")
                    .key_context(keys)
                    .track_focus(&self.focus)
                    .on_mouse_down(MouseButton::Left, cx.listener(|this, _, window, cx| this.focus.focus(window, cx)))
                    .flex()
                    .flex_1()
                    .min_h_0()
                    .when_some(rail, |d, rail| d.child(rail))
                    .child(body),
            )
    }
}

#[cfg(test)]
mod tests {
    // Not `super::*`: gpui's glob import brings its own `test` attribute.
    use std::sync::{Arc, Mutex};

    use gpui::{AppContext as _, Context, Entity, IntoElement, ParentElement as _, Render, Styled as _, TestAppContext, VisualTestContext, Window, div};
    use serde_json::json;

    use super::data::{Base, ChangedFile, Changes, CommitInfo, CommentStatus, Dismiss, DiffSource, FileDiff, Hunk, ReviewState, Row, RowKind, Target};
    use super::stream::{self, Item};
    use super::{DiffView, target_label};

    #[derive(Default)]
    struct Fake {
        changes: Changes,
        /// The paths of each `diff.files` call.
        asked: Arc<Mutex<Vec<Vec<String>>>>,
        /// The target of each `diff.changes` call.
        targets: Arc<Mutex<Vec<Target>>>,
        /// `(path, from, to)` of each `diff.context` call.
        context: Arc<Mutex<Vec<(String, u32, u32)>>>,
        /// The session's viewed marks, as review.state answers them.
        marks: Arc<Mutex<super::data::ViewedMarks>>,
        refuse_marks: bool,
        /// The open reviews, as review.state answers them.
        reviews: Arc<Mutex<ReviewState>>,
        dismissed: Arc<Mutex<Vec<Dismiss>>>,
        seen_calls: Arc<Mutex<u32>>,
    }

    impl DiffSource for Fake {
        fn changes(&self, _: &str, target: &Target) -> Result<Changes, String> {
            self.targets.lock().unwrap().push(target.clone());
            Ok(self.changes.clone())
        }
        fn files(&self, _: &str, _: &Target, paths: &[String]) -> Result<Vec<FileDiff>, String> {
            self.asked.lock().unwrap().push(paths.to_vec());
            let hunk = |header: &str, line| Hunk { header: header.into(), rows: vec![Row { kind: RowKind::Addition, old_line: 0, new_line: line, text: "fn a() {}".into() }] };
            Ok(paths.iter().map(|p| FileDiff { path: p.clone(), state: "text".into(), version: "v1".into(), hunks: vec![hunk("@@ -5 +5 @@", 5), hunk("@@ -9 +9 @@", 9)], error: None }).collect())
        }
        fn context(&self, _: &str, _: &Target, path: &str, from: u32, to: u32) -> Result<Vec<Row>, String> {
            self.context.lock().unwrap().push((path.to_owned(), from, to));
            Ok((from..=to.min(12)).map(|n| Row { kind: RowKind::Context, old_line: n, new_line: n, text: format!("line {n}") }).collect())
        }
        fn branches(&self, _: &str) -> Result<Vec<String>, String> {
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
            if viewed { marks.insert(path.into(), version.into()) } else { marks.remove(path) };
            Ok(marks.clone())
        }
        fn state(&self, _: &str) -> Result<ReviewState, String> {
            Ok(self.reviews.lock().unwrap().clone())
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

    #[test]
    fn the_toolbar_names_what_the_daemon_compared() {
        let mut changes = changed(0);
        assert_eq!(target_label(&changes), "Branch against main");
        changes.resolved = Target { base: Base::Branch, against: Some("refs/remotes/origin/dev".into()), commit: None };
        assert_eq!(target_label(&changes), "Branch against origin/dev");
        changes.resolved = Target { base: Base::Commit, against: None, commit: Some("0123456789".into()) };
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
                let super::DiffEvent::Keep(key, value) = event;
                if *key == "target" {
                    kept.lock().unwrap().push(serde_json::from_value::<Target>(value.clone()).unwrap());
                }
            })
        });
        act(&view, cx, "diff.target", json!({ "base": "staged", "against": "refs/heads/x" }));
        let staged = Target { base: Base::Staged, against: None, commit: None };
        assert_eq!(targets.lock().unwrap().last(), Some(&staged), "against is only for branch");
        assert_eq!(act(&view, cx, "diff.prev_commit", json!({}))["target"]["commit"], "c2", "off a commit, [ shows the newest");
        assert_eq!(act(&view, cx, "diff.prev_commit", json!({}))["target"]["commit"], "c1");
        assert_eq!(act(&view, cx, "diff.prev_commit", json!({}))["target"]["commit"], "c1", "the oldest stays");
        assert_eq!(act(&view, cx, "diff.next_commit", json!({}))["target"]["commit"], "c2");
        let kept: Vec<Base> = kept.lock().unwrap().iter().map(|t| t.base).collect();
        assert_eq!(kept, [Base::Staged, Base::Commit, Base::Commit, Base::Commit], "each change once; the oldest staying is no change");
    }

    #[gpui::test]
    fn expand_reads_a_gap_between_hunks_whole_and_the_end_a_step_at_a_time(cx: &mut TestAppContext) {
        let fake = Fake { changes: changed(1), ..Fake::default() };
        let asked = fake.context.clone();
        let (view, cx) = open(cx, fake);
        let expands = |view: &Entity<DiffView>, cx: &mut VisualTestContext| cx.read(|cx| view.read(cx).items.iter().filter_map(|i| if let Item::Expand(_, g) = i { Some(*g) } else { None }).collect::<Vec<_>>());
        assert_eq!(expands(&view, cx), [0, 1, 2], "above the first hunk, between them and after the last");
        view.update(cx, |v, cx| v.expand(0, 1, cx));
        cx.run_until_parked();
        assert_eq!(asked.lock().unwrap().last(), Some(&("src/f0000.rs".to_owned(), 6, 8)));
        assert_eq!(expands(&view, cx), [0, 2], "a gap between hunks opens whole");
        let opened = cx.read(|cx| view.read(cx).items.iter().filter(|i| matches!(i, Item::Opened(_, 1, _))).count());
        assert_eq!(opened, 3);
        view.update(cx, |v, cx| v.expand(0, 2, cx));
        cx.run_until_parked();
        assert_eq!(asked.lock().unwrap().last(), Some(&("src/f0000.rs".to_owned(), 10, 9 + stream::MORE_LINES)));
        assert_eq!(expands(&view, cx), [0], "the file ended before the step did");
    }

    #[gpui::test]
    fn split_pairs_the_sides_keeps_the_place_and_the_pane_keeps_it(cx: &mut TestAppContext) {
        let (view, cx) = open(cx, Fake { changes: changed(3), ..Fake::default() });
        let kept = Arc::new(Mutex::new(Vec::new()));
        let _keep = cx.update(|_, cx| {
            let kept = kept.clone();
            cx.subscribe(&view, move |_, event: &super::DiffEvent, _| {
                let super::DiffEvent::Keep(key, value) = event;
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

    fn open_reviewed(cx: &mut TestAppContext, unseen: bool) -> (Entity<DiffView>, &mut VisualTestContext, Fake) {
        let fake = Fake { changes: changed(2), reviews: Arc::new(Mutex::new(reviewed(unseen))), ..Fake::default() };
        let spare = Fake { changes: fake.changes.clone(), reviews: fake.reviews.clone(), dismissed: fake.dismissed.clone(), seen_calls: fake.seen_calls.clone(), ..Fake::default() };
        let (view, cx) = open(cx, fake);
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
            assert!(matches!(v.items.first(), Some(Item::Overview(0))));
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
            assert!(matches!(v.items.first(), Some(Item::Overview(0))), "the Overview still lists the review");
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
        cx.read(|cx| assert!(view.read(cx).items.iter().all(|i| !matches!(i, Item::Overview(_) | Item::Card(..))), "everything dismissed leaves no Overview"));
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

    #[gpui::test]
    fn dismissing_a_whole_review_sends_its_id(cx: &mut TestAppContext) {
        let (view, cx, spare) = open_reviewed(cx, false);
        view.update(cx, |v, cx| v.dismiss(Dismiss::Review("rv-1".into()), cx));
        cx.run_until_parked();
        assert_eq!(*spare.dismissed.lock().unwrap(), [Dismiss::Review("rv-1".into())]);
        cx.read(|cx| assert!(view.read(cx).reviews.as_ref().unwrap().open.is_empty()));
    }

    #[gpui::test]
    fn opening_on_an_unseen_review_marks_it_seen_once(cx: &mut TestAppContext) {
        let (view, cx, spare) = open_reviewed(cx, true);
        assert_eq!(*spare.seen_calls.lock().unwrap(), 1);
        view.update(cx, |v, cx| v.on_review_changed(cx));
        cx.run_until_parked();
        assert_eq!(*spare.seen_calls.lock().unwrap(), 1, "the next read finds it seen");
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
}
