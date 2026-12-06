//! A session's diff as a pane (`{ "view": "diff", "props": { "machine", "session", "target"? } }`),
//! after Hive's Changes view: a changed-files rail beside every file in one stream, with sticky
//! file headers, syntax colors and each file's state. Review-only: no stage, unstage or commit
//! (Hayden, #26). It reads through the daemon's `diff.*` ops on the session's machine and reads
//! again on that session's `diff.changed` event, never on a timer.

pub mod data;
pub mod stream;

use std::collections::{HashMap, HashSet};
use std::sync::Arc;

use gpui::prelude::FluentBuilder as _;
use gpui::*;
use serde_json::Value;

use crate::settings::{self, color as c, z};
use crate::ui::{self, Icon, shell};
use data::{Base, ChangedFile, Changes, DiffSource, FileDiff, RowKind, Target};
use stream::{Item, Note, RailRow, Spans};

pub const VIEW: &str = "diff";

const RAIL_WIDTH: f32 = 260.0;
const HEADER: f32 = 32.0;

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
    items: Vec<Item>,
    list: ListState,
    tree: bool,
    rail: bool,
    closed: HashSet<String>,
    folded: HashSet<String>,
    isolate: Option<String>,
    /// `daemon::diff_changes` when this view last read.
    seen: u64,
    focus: FocusHandle,
    _watch: Task<()>,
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

/// What the toolbar says the diff compares, from what the daemon resolved.
pub fn target_label(changes: &Changes) -> String {
    let target = &changes.resolved;
    match target.base {
        Base::Branch => {
            let against = target.against.as_deref().map(|r| r.trim_start_matches("refs/heads/").trim_start_matches("refs/remotes/")).unwrap_or(&changes.default_branch);
            if against.is_empty() { "Branch".into() } else { format!("Branch against {against}") }
        }
        Base::Uncommitted => "Uncommitted".into(),
        Base::Staged => "Staged".into(),
        Base::Unstaged => "Unstaged".into(),
        Base::LastCommit => "Last commit".into(),
        Base::Commit => match target.commit.as_deref() {
            Some(id) => format!("Commit {}", &id[..id.len().min(7)]),
            None => "Commit".into(),
        },
    }
}

impl DiffView {
    pub fn from_props(props: &Value, source: Arc<dyn DiffSource>, cx: &mut Context<Self>) -> Self {
        let session = props["session"].as_str().unwrap_or_default().to_owned();
        Self::new(session, Target::from_props(props), source, cx)
    }

    pub fn new(session: String, target: Target, source: Arc<dyn DiffSource>, cx: &mut Context<Self>) -> Self {
        let list = ListState::new(0, ListAlignment::Top, px(800.0));
        let weak = cx.entity().downgrade();
        list.set_scroll_handler(move |event, _, cx| {
            let visible = event.visible_range.clone();
            weak.update(cx, |this, cx| this.read_visible(visible, cx)).ok();
        });
        // The daemon state is one per process, and a test thread's change would wake this task on
        // another test's thread: tests call `refresh` themselves.
        let watch = if cfg!(test) { Task::ready(()) } else { Self::watch(cx) };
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
            items: Vec::new(),
            list,
            tree: true,
            rail: true,
            closed: HashSet::new(),
            folded: HashSet::new(),
            isolate: None,
            seen: 0,
            focus: cx.focus_handle(),
            _watch: watch,
        };
        view.refresh(cx);
        view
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
        windows.push(0);
        windows.dedup();
        self.changes = Some(changes);
        self.asked.clear();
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
            Ok(files) => self.loaded.extend(files.into_iter().map(|f| (f.path.clone(), f))),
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
        let changes = self.changes.as_ref();
        let files = changes.map_or(&[][..], |c| c.files.as_slice());
        let items = stream::items(files, if changes.is_some() { &self.loaded } else { &empty }, &self.folded, self.isolate.as_deref());
        let place = anchor.and_then(|(item, path)| {
            let file = files.iter().position(|f| Some(&f.path) == path.as_ref())?;
            match items.iter().position(|i| *i == item && i.file() == file) {
                Some(ix) => Some(ListOffset { item_ix: ix, offset_in_item: top.offset_in_item }),
                None => items.iter().position(|i| *i == Item::Header(file)).map(|ix| ListOffset { item_ix: ix, offset_in_item: px(0.0) }),
            }
        });
        self.items = items;
        self.list.reset(self.items.len());
        if let Some(place) = place {
            self.list.scroll_to(place);
        }
        cx.notify();
    }

    fn path_of(&self, file: usize) -> Option<&str> {
        self.files().get(file).map(|f| f.path.as_str())
    }

    /// The file at the top of the stream: the sticky header's, and the rail's current row.
    fn current_file(&self) -> Option<usize> {
        self.items.get(self.list.logical_scroll_top().item_ix).map(Item::file)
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
        if let Some(ix) = self.items.iter().position(|i| *i == Item::Header(file)) {
            self.list.scroll_to(ListOffset { item_ix: ix, offset_in_item: px(0.0) });
        }
        cx.notify();
    }

    fn render_item(&mut self, ix: usize, _: &mut Window, cx: &mut Context<Self>) -> AnyElement {
        let Some(item) = self.items.get(ix).cloned() else { return div().into_any_element() };
        let Some(file) = self.files().get(item.file()).cloned() else { return div().into_any_element() };
        // A list item is as wide as its content unless told otherwise, and row tints must reach the edge.
        div().w_full().child(match item {
            Item::Header(f) => self.file_header("diff-file", f, &file, cx).into_any_element(),
            Item::Gap(_) => div().h(z(12.0)).into_any_element(),
            Item::Note(_, note) => note_row(&note).into_any_element(),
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
            Item::Row(_, h, r) => {
                let Some(row) = self.loaded.get(&file.path).and_then(|d| d.hunks.get(h)).and_then(|h| h.rows.get(r)) else { return div().into_any_element() };
                let spans = self.spans.get(&file.path).and_then(|(_, s)| s.as_ref()).and_then(|s| s.get(h)?.get(r)).cloned().unwrap_or_default();
                diff_row(row, spans).into_any_element()
            }
        })
        .into_any_element()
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
    }

    fn toolbar(&self, cx: &mut Context<Self>) -> Div {
        let files = self.files();
        let (added, removed) = files.iter().fold((0u32, 0u32), |(a, d), f| (a + f.additions, d + f.deletions));
        let label = self.changes.as_ref().map(target_label).unwrap_or_default();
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
            .child(div().flex_none().text_size(z(13.0)).font_weight(FontWeight::MEDIUM).child(label))
            .when_some(fallback, |d, why| d.child(div().min_w_0().truncate().text_size(z(12.0)).text_color(c("dim")).child(why)))
            .child(div().flex_1())
            .when(self.changes.is_some(), |d| {
                d.child(div().flex_none().text_size(z(12.0)).text_color(c("dim")).child(if files.len() == 1 { "1 file".to_owned() } else { format!("{} files", files.len()) }))
                    .child(div().flex().flex_none().gap(z(6.0)).font_family(mono()).text_size(z(12.0)).child(div().text_color(c("git_added")).child(format!("+{added}"))).child(div().text_color(c("git_removed")).child(format!("-{removed}"))))
            })
            .child(
                ui::segmented()
                    .child(ui::segment("diff-tree", "Tree", None, self.tree).on_click(cx.listener(|this, _, _, cx| {
                        this.tree = true;
                        cx.notify();
                    })))
                    .child(ui::segment("diff-flat", "Flat", None, !self.tree).on_click(cx.listener(|this, _, _, cx| {
                        this.tree = false;
                        cx.notify();
                    }))),
            )
    }

    fn rail(&self, cx: &mut Context<Self>) -> Stateful<Div> {
        let files = self.files();
        let current = self.current_file();
        let rows = stream::rail_rows(files, self.tree, &self.closed);
        div()
            .id("diff-rail-rows")
            .flex()
            .flex_col()
            .flex_none()
            .w(z(RAIL_WIDTH))
            .h_full()
            .py(z(4.0))
            .overflow_y_scroll()
            .border_r_1()
            .border_color(c("border"))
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
                        .child(ui::icon(Icon::Document, 14.0, c("dim")))
                        .child(div().flex_1().min_w_0().truncate().child(name))
                        .child(counts(f, 11.5))
                        .child(div().flex_none().w(z(12.0)).text_center().font_family(mono()).font_weight(FontWeight::SEMIBOLD).text_size(z(11.5)).text_color(status_color(f)).child(f.letter()));
                    if current == Some(file) { ui::quiet_selection(row) } else { row.hover(|s| s.bg(c("row_step"))) }
                }
            }))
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
        let error = self.error.clone();
        div()
            .flex_1()
            .min_w_0()
            .h_full()
            .flex()
            .flex_col()
            .when_some(error, |d, e| d.child(div().flex_none().px(z(12.0)).py(z(6.0)).text_size(z(12.0)).text_color(ui::danger()).child(format!("Couldn't read the changes again: {e}"))))
            .child(
                div()
                    .relative()
                    .flex_1()
                    .min_h_0()
                    .child(list(self.list.clone(), cx.processor(|this, ix, window, cx| this.render_item(ix, window, cx))).size_full())
                    .when_some(sticky, |d, header| d.child(div().absolute().top_0().left_0().right_0().child(header))),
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

fn diff_row(row: &data::Row, spans: Vec<(std::ops::Range<usize>, HighlightStyle)>) -> Div {
    let (bg, marker) = match row.kind {
        RowKind::Addition => (Some(c("diff_added_bg")), "+"),
        RowKind::Deletion => (Some(c("diff_removed_bg")), "-"),
        RowKind::Context => (None, " "),
    };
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
        div()
            .id("diff-view")
            .track_focus(&self.focus)
            .size_full()
            .flex()
            .flex_col()
            .bg(c("surface"))
            .text_color(c("foreground"))
            .font_family(settings::get().ui_font_family.clone())
            .child(self.toolbar(cx))
            .child(div().flex().flex_1().min_h_0().when_some(rail, |d, rail| d.child(rail)).child(body))
    }
}

#[cfg(test)]
mod tests {
    // Not `super::*`: gpui's glob import brings its own `test` attribute.
    use std::sync::{Arc, Mutex};

    use gpui::{AppContext as _, Context, Entity, IntoElement, ParentElement as _, Render, Styled as _, TestAppContext, VisualTestContext, Window, div};
    use serde_json::json;

    use super::data::{Base, ChangedFile, Changes, DiffSource, FileDiff, Hunk, Row, RowKind, Target};
    use super::stream::{self, Item};
    use super::{DiffView, target_label};

    #[derive(Default)]
    struct Fake {
        changes: Changes,
        /// The paths of each `diff.files` call.
        asked: Arc<Mutex<Vec<Vec<String>>>>,
    }

    impl DiffSource for Fake {
        fn changes(&self, _: &str, _: &Target) -> Result<Changes, String> {
            Ok(self.changes.clone())
        }
        fn files(&self, _: &str, _: &Target, paths: &[String]) -> Result<Vec<FileDiff>, String> {
            self.asked.lock().unwrap().push(paths.to_vec());
            Ok(paths
                .iter()
                .map(|p| FileDiff { path: p.clone(), state: "text".into(), version: "v1".into(), hunks: vec![Hunk { header: "@@ -1 +1 @@".into(), rows: vec![Row { kind: RowKind::Addition, old_line: 0, new_line: 1, text: "fn a() {}".into() }] }], error: None })
                .collect())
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
        let (host, cx) = cx.add_window_view(|_, cx| Host(cx.new(|cx| DiffView::from_props(&json!({ "session": "s-1", "machine": "local" }), Arc::new(fake), cx))));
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
        assert_eq!(rows(&view, cx), 2);
        view.update(cx, |v, cx| v.toggle_fold(0, cx));
        assert_eq!(rows(&view, cx), 1);
        view.update(cx, |v, cx| v.refresh(cx));
        cx.run_until_parked();
        assert_eq!(rows(&view, cx), 1, "the fold is view state and outlives a read");
    }

    #[gpui::test]
    fn a_session_with_no_checkout_says_why(cx: &mut TestAppContext) {
        let changes = Changes { unavailable: Some("A chat has no checkout.".into()), ..Changes::default() };
        let (view, cx) = open(cx, Fake { changes, ..Fake::default() });
        cx.read(|cx| assert!(view.read(cx).items.is_empty()));
        assert!(cx.debug_bounds("diff-rail-0").is_none(), "no rail without files");
    }
}
