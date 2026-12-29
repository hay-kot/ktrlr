//! The Documents pane of a joined share: the host's project as a tree and the open document in the Markdown reader. The pane never sees a
//! path of the host's disk: the daemon that joined gives each document an id, a title and a folder to show (`share.joined_documents`), and reads
//! by the id. Everything here is a stranger's text, so a link leads only to a document of the same list or to a web page, and a picture is
//! never loaded.

use std::cell::Cell;
use std::collections::{HashMap, HashSet};
use std::rc::Rc;
use std::sync::Arc;

use gpui::prelude::FluentBuilder as _;
use gpui::*;
use gpui_base::RenderedText;
use gpui_base::text::TextViewState;
use ktrlr_proto::{ErrorKind, RpcError};
use serde::Deserialize;
use serde_json::{Value, json};

use crate::conversation_view::space;
use crate::daemon;
use crate::drive_view::data::{self, Entry, Kind, NavRow};
use crate::markdown::{doc_links, reader};
use crate::sessions::calls::SessionCalls;
use crate::settings::{color as c, z};
use crate::sharing::joined::{JoinedState, conversation_session};
use crate::sharing::pictures::Pictures;
use crate::sharing::threads::{Source, Threads};
use crate::ui::list_nav::{self, ByKeyboard, Edge, Nav, nav_key};
use crate::ui::side_width::{OwnSidebar, Side, SideWidth, Size, Spec};
use crate::ui::{self, Icon, Load, Place, file_tree, row_window, tokens, tree};

pub const VIEW: &str = "share-documents";

const TREE: Spec = Spec { key: "share.documents.tree", side: Side::Left, default: Size::Px(ui::shell::SIDEBAR), min: 180.0, max_share: 0.6 };

/// The most folders the tree makes. A project of 5,000 documents has far fewer, and every draw walks them all.
const MAX_FOLDERS: usize = 5_000;

/// The most folders a document may sit in. A stranger's list must not be able to make a tree of a million rows.
const MAX_DEPTH: usize = 32;

#[derive(Clone, Debug, Deserialize)]
struct Listed {
    id: String,
    title: String,
    #[serde(default)]
    folder: String,
    name: String,
    kind: String,
}

#[derive(Default)]
struct Listing {
    /// In the tree's order, folders included.
    entries: Vec<Entry>,
    /// The id of each document, by its place in the tree.
    ids: HashMap<String, String>,
    /// The document a bare name in a wikilink means: the first one of that name, with and without its extension.
    names: HashMap<String, String>,
    left_out: usize,
}

impl Listing {
    fn of(answer: &Value) -> Listing {
        let documents: Vec<Listed> = answer["documents"].as_array().into_iter().flatten().filter_map(|row| serde_json::from_value(row.clone()).ok()).collect();
        let mut listing = Listing { left_out: answer["left_out"].as_u64().unwrap_or(0) as usize, ..Listing::default() };
        let mut folders = HashSet::new();
        for document in documents {
            let path = if document.folder.is_empty() { document.name.clone() } else { format!("{}/{}", document.folder, document.name) };
            if listing.ids.contains_key(&path) {
                continue;
            }
            let depth = path.matches('/').count();
            let new: Vec<String> = path.match_indices('/').take(MAX_DEPTH).map(|(at, _)| path[..at].to_owned()).filter(|folder| !folders.contains(folder)).collect();
            if depth > MAX_DEPTH || folders.len() + new.len() > MAX_FOLDERS {
                listing.left_out += 1;
                continue;
            }
            for folder in new {
                listing.entries.push(entry(folder.clone(), Kind::Dir, None));
                folders.insert(folder);
            }
            let kind = match document.kind.as_str() {
                "markdown" => Kind::Markdown,
                "html" => Kind::Html,
                _ => Kind::Other,
            };
            let bare = document.name.rsplit_once('.').map_or(document.name.as_str(), |(stem, _)| stem);
            for name in [document.name.as_str(), bare] {
                listing.names.entry(name.to_owned()).or_insert_with(|| path.clone());
            }
            listing.entries.push(entry(path.clone(), kind, Some(document.title)));
            listing.ids.insert(path, document.id);
        }
        data::sort_tree(&mut listing.entries);
        listing
    }

    fn title<'a>(&'a self, path: &'a str) -> &'a str {
        self.entries.iter().find(|entry| entry.path == path).map_or(path, |entry| entry.label())
    }

    fn known(&self, path: &str) -> Option<String> {
        let with_extension = format!("{path}.md");
        [path, &with_extension].into_iter().find(|path| self.ids.contains_key(*path)).map(str::to_owned)
    }

    /// Where the links of the document in `folder` lead: only ever to a document of this list.
    fn links(&self, folder: &str, body: &str, share: &str) -> Vec<(String, Option<doc_links::Target>)> {
        let (names, paths) = doc_links::scan(body);
        let target = |path: Option<String>| path.map(|path| doc_links::Target { project: share.to_owned(), path });
        let wiki = names.into_iter().map(|name| {
            let bare = name.split('#').next().unwrap_or_default();
            let found = self.known(bare).or_else(|| self.names.get(bare).cloned());
            (doc_links::wiki_url(&name), target(found))
        });
        let beside = paths.into_iter().map(|link| {
            let found = beside(folder, &link).and_then(|path| self.known(&path));
            (link, target(found))
        });
        wiki.chain(beside).collect()
    }
}

fn entry(path: String, kind: Kind, title: Option<String>) -> Entry {
    Entry { path, kind, title, modified: String::new(), tags: Vec::new() }
}

/// The place in the list a relative link of a document in `folder` names. None for one that climbs out of the project.
fn beside(folder: &str, link: &str) -> Option<String> {
    let link = crate::file_link::decode(link.split(['#', '?']).next()?).ok()?;
    let mut parts: Vec<&str> = folder.split('/').filter(|part| !part.is_empty()).collect();
    for part in link.split('/') {
        match part {
            "" | "." => {}
            ".." => {
                parts.pop()?;
            }
            part => parts.push(part),
        }
    }
    (!parts.is_empty()).then(|| parts.join("/"))
}

/// What the daemon holds of the open document.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "snake_case")]
enum State {
    Loading,
    Ready,
    TooBig,
    Html,
    Gone,
    #[serde(other)]
    Unreadable,
}

struct Text {
    state: State,
    /// The document as the reader takes it, header included.
    markdown: String,
    /// The bytes of that header, the text under it and the line of the file that text starts on.
    header: usize,
    body: String,
    body_line: u32,
    links: Vec<(String, Option<doc_links::Target>)>,
}

struct Open {
    id: String,
    /// Its place in the tree when it was last listed: the bar keeps the name of a document that is gone.
    path: String,
    /// Failed when the daemon could not be asked; it is asked again at the next news.
    shown: Load<State>,
}

/// The share as this app holds it now.
#[derive(Clone, PartialEq)]
struct Now {
    on: bool,
    over: bool,
    live: bool,
    host: String,
    revision: u64,
    news: u64,
}

pub struct DocumentsView {
    share: String,
    calls: Arc<dyn SessionCalls>,
    listing: Load<Arc<Listing>>,
    /// The revision of the list the last read asked for, and whether that read is on its way.
    list_asked: Option<u64>,
    list_reading: bool,
    open: Option<Open>,
    /// A document asked for before the list came.
    wanted: Option<String>,
    /// The news of the last read of the open document, and whether a read is on its way.
    text_asked: Option<u64>,
    text_reading: bool,
    markdown: Option<Entity<TextViewState>>,
    links: doc_links::Links,
    folded: HashSet<String>,
    cursor: Option<String>,
    by_keyboard: ByKeyboard,
    tree: SideWidth,
    tree_focus: FocusHandle,
    scroll: ScrollHandle,
    reveal_row: Cell<Option<usize>>,
    pane: Rc<Cell<Pixels>>,
    column: crate::markdown::mermaid::card::ColumnWidth,
    pictures: Pictures,
    /// The pane, for the keys of the reader.
    focus: FocusHandle,
    threads: Entity<Threads>,
    /// The parse whose marks are painted, and in which colour, until the threads change.
    painted: Option<(RenderedText, Hsla)>,
    reader_watch: Option<Subscription>,
    _threads: Subscription,
    _watch: Task<()>,
}

impl OwnSidebar for DocumentsView {
    fn fold_sidebar(&mut self, hidden: Option<bool>, cx: &mut Context<Self>) {
        if hidden != Some(self.tree.hidden()) {
            self.tree.toggle();
            cx.notify();
        }
    }

    #[cfg(test)]
    fn sidebar_hidden(&self) -> bool {
        self.tree.hidden()
    }
}

impl DocumentsView {
    pub fn new(share: String, calls: Arc<dyn SessionCalls>, cx: &mut Context<Self>) -> Self {
        let focus = cx.focus_handle();
        let threads = cx.new(|cx| Threads::new(Source::Joined(share.clone()), calls.clone(), focus.clone(), cx));
        let marks = cx.observe(&threads, |this, _, cx| {
            this.painted = None;
            this.paint(cx);
            cx.notify();
        });
        let mut view = DocumentsView {
            share,
            calls,
            listing: Load::Loading,
            list_asked: None,
            list_reading: false,
            open: None,
            wanted: None,
            text_asked: None,
            text_reading: false,
            markdown: None,
            links: doc_links::Links::default(),
            folded: HashSet::new(),
            cursor: None,
            by_keyboard: ByKeyboard::default(),
            tree: SideWidth::load(TREE),
            tree_focus: cx.focus_handle(),
            scroll: ScrollHandle::new(),
            reveal_row: Cell::new(None),
            pane: Rc::default(),
            column: Default::default(),
            pictures: Pictures::default(),
            focus,
            threads,
            painted: None,
            reader_watch: None,
            _threads: marks,
            _watch: daemon::watch_view(cx, Self::follow),
        };
        view.follow(cx);
        view
    }

    pub fn share(&self) -> &str {
        &self.share
    }

    #[cfg(test)]
    pub fn threads_for_test(&self) -> Entity<Threads> {
        self.threads.clone()
    }

    #[cfg(test)]
    pub fn reader_for_test(&self) -> Entity<TextViewState> {
        self.markdown.clone().expect("the document is open")
    }

    fn now(&self) -> Option<Now> {
        daemon::with_joined(|joined| {
            let view = joined.get(&self.share)?;
            Some(Now {
                on: view.has_part("documents"),
                over: view.is_over(),
                live: view.state == JoinedState::Live,
                host: view.host_name(),
                revision: view.documents_revision,
                news: joined.document_news(&self.share),
            })
        })
    }

    /// Reads what the news says is new. One read of each kind is on its way at most; news that comes meanwhile is read after it.
    pub fn follow(&mut self, cx: &mut Context<Self>) {
        let Some(now) = self.now() else { return cx.notify() };
        if !now.on {
            // The host took the documents back: nothing of them stays here.
            self.listing = Load::Loading;
            (self.list_asked, self.text_asked) = (None, None);
            (self.open, self.markdown, self.cursor) = (None, None, None);
            self.links.clear();
            self.threads.update(cx, |threads, cx| threads.open(None, cx));
            return cx.notify();
        }
        self.read_list(&now, cx);
        self.read_text(&now, cx);
        cx.notify();
    }

    fn read_list(&mut self, now: &Now, cx: &mut Context<Self>) {
        if self.list_reading || (self.list_asked == Some(now.revision) && !matches!(self.listing, Load::Failed(_))) {
            return;
        }
        self.list_reading = true;
        self.list_asked = Some(now.revision);
        let (calls, share) = (self.calls.clone(), self.share.clone());
        let read = cx
            .background_executor()
            .spawn(async move { calls.lifecycle("share.joined_documents", json!({ "joined": share })).map(|answer| (answer["listed"] != false).then(|| Arc::new(Listing::of(&answer)))) });
        cx.spawn(async move |this, cx| {
            let answer = read.await;
            let _ = this.update(cx, |this, cx| {
                this.list_reading = false;
                // Switched off, and perhaps on again, while this was on its way.
                if this.list_asked.is_none() {
                    return this.follow(cx);
                }
                match answer {
                    // The host's list is on its way, and the next revision brings it.
                    Ok(None) => {
                        this.listing = Load::Loading;
                        this.follow(cx);
                    }
                    Ok(Some(listing)) => {
                        this.listing = Load::Ready(listing);
                        // Its links lead to what the list holds now.
                        this.text_asked = None;
                        if let Some(path) = this.wanted.take() {
                            this.open_path(&path, cx);
                        }
                        this.follow(cx);
                    }
                    // The next news asks again: at once would be a loop.
                    Err(e) => {
                        this.listing = Load::Failed(e.message.into());
                        cx.notify();
                    }
                }
            });
        })
        .detach();
    }

    fn read_text(&mut self, now: &Now, cx: &mut Context<Self>) {
        let (Some(open), Load::Ready(listing)) = (&self.open, &self.listing) else { return };
        if self.text_reading || (self.text_asked == Some(now.news) && !matches!(open.shown, Load::Failed(_))) {
            return;
        }
        self.text_reading = true;
        self.text_asked = Some(now.news);
        let (calls, share, listing, id, path) = (self.calls.clone(), self.share.clone(), listing.clone(), open.id.clone(), open.path.clone());
        let asked = id.clone();
        let read = cx.background_executor().spawn(async move {
            let answer = calls.lifecycle("share.joined_document", json!({ "joined": share, "document": id }));
            answer.map(|answer| text_of(&answer, &listing, &path, &share))
        });
        cx.spawn(async move |this, cx| {
            let answer = read.await;
            let _ = this.update(cx, |this, cx| this.text_came(&asked, answer, cx));
        })
        .detach();
    }

    fn text_came(&mut self, id: &str, answer: Result<Text, RpcError>, cx: &mut Context<Self>) {
        self.text_reading = false;
        // Another document was opened, or the documents were switched off, while this was on its way.
        let Some(open) = self.open.as_mut().filter(|open| open.id == id) else {
            self.text_asked = None;
            return self.follow(cx);
        };
        let failed = match answer {
            Ok(text) => {
                open.shown = Load::Ready(text.state);
                if text.state == State::Ready {
                    self.links.clear();
                    self.links.set(text.links);
                    match &self.markdown {
                        Some(state) => state.update(cx, |state, cx| {
                            state.set_text(&text.markdown, cx);
                            state.invalidate_inline_layout(cx);
                        }),
                        None => {
                            let state = reader::state(&text.markdown, cx);
                            self.reader_watch = Some(cx.observe(&state, |this, _, cx| this.paint(cx)));
                            self.markdown = Some(state);
                        }
                    }
                    if let Some(state) = &self.markdown {
                        self.threads.update(cx, |threads, cx| threads.set_text(state, text.header, &text.body, text.body_line, cx));
                    }
                }
                false
            }
            Err(e) if e.kind() == ErrorKind::NotFound => {
                open.shown = Load::Ready(State::Gone);
                false
            }
            Err(e) => {
                open.shown = Load::Failed(e.message.into());
                true
            }
        };
        // The next news asks a failed read again: at once would be a loop.
        if failed { cx.notify() } else { self.follow(cx) }
    }

    /// Opens the document at `path` of the list, once there is one. Answers false when the list has no such document.
    pub fn show(&mut self, path: &str, cx: &mut Context<Self>) -> bool {
        if let Load::Ready(listing) = &self.listing {
            let listed = listing.ids.contains_key(path);
            self.open_path(path, cx);
            return listed;
        }
        self.wanted = Some(path.to_owned());
        true
    }

    /// The tree takes the keys: the reader has none of its own.
    pub fn focus_target(&self) -> FocusHandle {
        self.tree_focus.clone()
    }

    fn open_path(&mut self, path: &str, cx: &mut Context<Self>) {
        let Load::Ready(listing) = &self.listing else { return };
        let Some(id) = listing.ids.get(path) else { return };
        if self.open.as_ref().is_some_and(|open| open.id == *id) {
            return;
        }
        self.open = Some(Open { id: id.clone(), path: path.to_owned(), shown: Load::Loading });
        self.cursor = Some(path.to_owned());
        self.folded = data::folds_showing(&listing.entries, &self.folded, path, false);
        let at = data::tree_rows(&listing.entries, &self.folded).iter().position(|entry| entry.path == path);
        self.reveal_row.set(at);
        // A new state, so the document starts at its top.
        self.markdown = None;
        self.painted = None;
        self.links.clear();
        self.text_asked = None;
        let id = id.clone();
        self.threads.update(cx, |threads, cx| threads.open(Some(&id), cx));
        self.follow(cx);
    }

    /// Marks the words people commented on, once the reader has read the text.
    fn paint(&mut self, cx: &mut Context<Self>) {
        let Some(state) = self.markdown.clone() else { return };
        let painting = (state.read(cx).rendered_text(), c("comment_mark"));
        if self.painted.as_ref() == Some(&painting) {
            return;
        }
        let Some(highlights) = self.threads.read(cx).highlights(&painting.0) else { return };
        if state.update(cx, |state, cx| state.set_range_highlights(highlights, cx).is_ok()) {
            self.painted = Some(painting);
        }
    }

    #[cfg(test)]
    pub(super) fn mark_color_for_test(&self) -> Option<Hsla> {
        self.painted.as_ref().map(|(_, color)| *color)
    }

    fn toggle(&mut self, folder: &str, cx: &mut Context<Self>) {
        if !self.folded.remove(folder) {
            self.folded.insert(folder.to_owned());
        }
        cx.notify();
    }

    fn key(&mut self, event: &KeyDownEvent, _: &mut Window, cx: &mut Context<Self>) {
        let (Some(key), Load::Ready(listing)) = (nav_key(&event.keystroke.key).filter(|_| !event.keystroke.modifiers.modified()), &self.listing) else { return };
        cx.stop_propagation();
        let rows = data::tree_rows(&listing.entries, &self.folded);
        let from = self.cursor.as_deref().or(self.open.as_ref().map(|open| open.path.as_str()));
        let at = from.and_then(|path| rows.iter().position(|entry| entry.path == path));
        let nav_rows: Vec<NavRow> = rows.iter().map(|entry| NavRow::new(entry, &self.folded)).collect();
        let nav = list_nav::step(at, key, &nav_rows, list_nav::PAGE, Edge::Clamp);
        let place = |at: usize| (rows[at].path.clone(), rows[at].kind == Kind::Dir);
        self.by_keyboard.key();
        match nav {
            Nav::Move(at) => {
                self.cursor = Some(place(at).0);
                self.reveal_row.set(Some(at));
            }
            Nav::Fold(at, _) => {
                let (path, _) = place(at);
                self.cursor = Some(path.clone());
                self.toggle(&path, cx);
            }
            Nav::Activate(at) => {
                let (path, folder) = place(at);
                self.cursor = Some(path.clone());
                if folder { self.toggle(&path, cx) } else { self.open_path(&path, cx) }
            }
            Nav::Stay => {}
        }
        cx.notify();
    }

    /// The rows near the scroll position, or near a row that waits to scroll into view, as `DriveView::rows_in_view` picks them.
    fn rows_in_view(&self, count: usize) -> row_window::InView {
        let row = f32::from(z(tree::ROW_HEIGHT));
        let heights = vec![row; count];
        let viewport = f32::from(self.scroll.bounds().size.height);
        let viewport = if viewport > 0.0 { viewport } else { row_window::FIRST_VIEWPORT * crate::settings::zoom() };
        if let Some(at) = self.reveal_row.take().filter(|at| *at < count) {
            let span = row_window::in_view(&heights, at as f32 * row - viewport / 2.0, viewport);
            if span.rows.contains(&at) {
                self.scroll.scroll_to_item(ROWS_SPACER + 1 + at - span.rows.start);
            }
            return span;
        }
        let rows_top = self.scroll.bounds_for_item(ROWS_SPACER).map_or(0.0, |b| f32::from(b.top() - self.scroll.bounds().top()));
        row_window::in_view(&heights, -f32::from(self.scroll.offset().y) - rows_top, viewport)
    }

    fn row(&self, entry: &Entry, cx: &mut Context<Self>) -> AnyElement {
        let folder = entry.kind == Kind::Dir;
        let open = !self.folded.contains(&entry.path);
        let selected = self.open.as_ref().is_some_and(|open| open.path == entry.path);
        let icon = if folder { file_tree::for_folder(entry.name(), open) } else { file_tree::for_file(entry.name()) };
        let selector = format!("share-documents-row-{}", entry.path);
        let path = entry.path.clone();
        let row = tree::FILES
            .row(entry.depth(), folder.then_some(open), file_tree::row_icon(icon), entry.label().to_owned())
            .id(SharedString::from(selector.clone()))
            .debug_selector(move || selector.clone())
            .cursor_pointer()
            .when(!selected, |d| d.hover(|s| s.bg(c("row_step"))))
            .on_click(cx.listener(move |this, _, _, cx| if folder { this.toggle(&path, cx) } else { this.open_path(&path, cx) }));
        if selected {
            ui::quiet_selection(row)
        } else if self.by_keyboard.shows() && self.cursor.as_deref() == Some(entry.path.as_str()) {
            ui::keyboard_focus(row)
        } else {
            row
        }
        .into_any_element()
    }

    fn render_tree(&self, cx: &mut Context<Self>) -> AnyElement {
        if let Some(note) = ui::load_note("share-documents-list", &self.listing, |listing| listing.entries.is_empty(), "No documents yet", Place::List) {
            return note;
        }
        let Load::Ready(listing) = &self.listing else { return div().into_any_element() };
        let rows = data::tree_row_places(&listing.entries, &self.folded);
        let span = self.rows_in_view(rows.len());
        let left_out = (listing.left_out > 0).then(|| ui::empty_hint(format!("{} more are not listed", listing.left_out)));
        div()
            .id("share-documents-tree")
            .debug_selector(|| "share-documents-tree".into())
            .track_focus(&self.tree_focus)
            .on_key_down(cx.listener(Self::key))
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(|this, _, window, cx| {
                    this.by_keyboard.pointer();
                    window.focus(&this.tree_focus, cx);
                }),
            )
            .size_full()
            .flex()
            .flex_col()
            .overflow_y_scroll()
            .track_scroll(&self.scroll)
            .child(div().flex_none().h(z(4.0)))
            .child(div().flex_none().h(px(span.above)))
            .children(rows[span.rows.clone()].iter().map(|&at| self.row(&listing.entries[at], cx)))
            .child(div().flex_none().h(px(span.below)))
            .children(left_out)
            .child(div().flex_none().h(z(4.0)))
            .into_any_element()
    }

    fn render_reader(&self, now: &Now, cx: &mut Context<Self>) -> AnyElement {
        let note = |title: &str, body: String| ui::empty_state(title.to_owned(), Some(body.into())).debug_selector(|| "share-documents-note".into()).into_any_element();
        let host = &now.host;
        let Some(open) = &self.open else {
            return match &self.listing {
                Load::Ready(listing) if listing.entries.is_empty() => note("No documents yet", format!("{host}'s project has no Markdown or HTML documents.")),
                Load::Ready(_) => note("No document open", "Pick one from the list.".to_owned()),
                _ if now.over => note("This share has ended", "Its documents are no longer here.".to_owned()),
                _ if !now.live => note("Not connected", format!("The documents come when {host} is back.")),
                _ => ui::empty_state(ui::load::LOADING, None).into_any_element(),
            };
        };
        match &open.shown {
            Load::Failed(e) => ui::failed_note("share-document-failed", e.clone(), Place::Pane, None),
            Load::Ready(State::Gone) => note("No longer there", format!("{host} deleted or moved this document.")),
            Load::Ready(State::TooBig) => note("Too big to show", "Only documents up to 1 MiB go to guests.".to_owned()),
            Load::Ready(State::Html) => note("An HTML document", "Guests see its name, not what is in it.".to_owned()),
            Load::Ready(State::Unreadable) => note("Couldn't read it", format!("{host}'s computer could not read this document.")),
            Load::Loading | Load::Ready(State::Loading) if now.over => note("This share has ended", "The document did not come in time.".to_owned()),
            Load::Loading | Load::Ready(State::Loading) if !now.live => note("Not connected", format!("The document comes when {host} is back.")),
            Load::Loading | Load::Ready(State::Loading) => ui::empty_state(ui::load::LOADING, None).into_any_element(),
            Load::Ready(State::Ready) => match &self.markdown {
                Some(state) => {
                    let this = cx.weak_entity();
                    let follow: doc_links::Open = Arc::new(move |_, path, _, cx| {
                        this.update(cx, |this, cx| this.open_path(&path, cx)).ok();
                    });
                    let links = doc_links::Wiring { links: self.links.clone(), open: follow, terms: Default::default(), machine: Some(conversation_session(&self.share)) };
                    let threads = self.threads.downgrade();
                    let on_select: reader::OnSelect = Rc::new(move |selection, _, cx| {
                        threads.update(cx, |threads, cx| threads.selected(selection, cx)).ok();
                    });
                    let options = reader::Options { column: self.column.clone(), images: Some(self.pictures.resolver()), links: Some(links), on_select: Some(on_select), ..Default::default() };
                    div().debug_selector(|| "share-documents-reader".into()).size_full().child(reader::column(state, self.pane.clone(), options, cx)).into_any_element()
                }
                None => div().into_any_element(),
            },
        }
    }

    fn bar(&self, cx: &mut Context<Self>) -> Div {
        let toggle = ui::icon_button("share-documents-toggle", Icon::Sidebar, false)
            .debug_selector(|| "share-documents-toggle".into())
            .tooltip(|_, cx| cx.new(|_| ui::Tip("Show or hide the list".into())).into())
            .on_click(cx.listener(|this, _, _, cx| {
                this.tree.toggle();
                cx.notify();
            }));
        let (folder, name) = self.open.as_ref().map_or(("", ""), |open| open.path.rsplit_once('/').unwrap_or(("", &open.path)));
        div()
            .flex()
            .flex_none()
            .items_center()
            .gap(z(space::ROW))
            .h(z(ui::shell::BAR))
            .px(z(space::TOP))
            .border_b_1()
            .border_color(c("border"))
            .child(toggle)
            .child(div().min_w_0().truncate().text_size(z(tokens::text::FIELD)).font_weight(FontWeight::SEMIBOLD).child(name.to_owned()))
            .child(div().flex_1().min_w_0().truncate().font_family(ui::mono()).text_size(z(tokens::text::DETAIL)).text_color(c("dim")).child(folder.to_owned()))
            .children(self.has_text().then(|| self.threads.update(cx, |threads, cx| threads.controls(cx))))
    }

    fn has_text(&self) -> bool {
        self.markdown.is_some() && matches!(self.open.as_ref().map(|open| &open.shown), Some(Load::Ready(State::Ready)))
    }
}

/// The spacer above the built rows among the children of the scrolling tree: the gap at the top comes first.
const ROWS_SPACER: usize = 1;

impl Render for DocumentsView {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        // A switch of the theme only draws again, and the marks hold the colour they were painted in.
        self.paint(cx);
        let frame = div()
            .id("share-documents")
            .debug_selector(|| "share-documents".into())
            .size_full()
            .track_focus(&self.focus)
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(|this, _, window, cx| {
                    if !this.focus.contains_focused(window, cx) {
                        window.focus(&this.focus, cx);
                    }
                }),
            )
            .on_key_down(cx.listener(|this, event: &KeyDownEvent, window, cx| {
                let asks = event.keystroke.key == "c" && !event.keystroke.modifiers.modified();
                if asks && this.threads.update(cx, |threads, cx| threads.comment_on_pick(window, cx)) {
                    cx.stop_propagation();
                }
            }));
        let now = self.now();
        let Some(now) = now.filter(|now| now.on) else {
            let body = self.now().map_or_else(|| "This share has ended.".to_owned(), |now| format!("{} no longer shares documents.", now.host));
            return frame.child(ui::empty_state("No documents here", Some(body.into())).debug_selector(|| "share-documents-off".into()));
        };
        let tree = (!self.tree.hidden()).then(|| self.tree.panel("share-documents-edge", |this: &mut Self| &mut this.tree, cx).child(self.render_tree(cx)));
        let reader = self.render_reader(&now, cx);
        // A box someone writes in stays while the document is away.
        let has_text = self.has_text();
        let reading = self.threads.update(cx, |threads, cx| {
            let overlay = threads.overlay(cx);
            threads.beside(div().flex_1().min_w_0().h_full().child(reader).children(overlay), has_text, cx)
        });
        frame.child(
            div()
                .size_full()
                .flex()
                .flex_col()
                .child(self.bar(cx))
                .child(div().relative().flex().flex_1().min_h_0().children(tree).child(reading))
                .child(SideWidth::drag_listener(|this: &mut Self| &mut this.tree, cx)),
        )
    }
}

fn text_of(answer: &Value, listing: &Listing, path: &str, share: &str) -> Text {
    let state = serde_json::from_value(answer["state"].clone()).unwrap_or(State::Unreadable);
    if state != State::Ready {
        return Text { state, markdown: String::new(), header: 0, body: String::new(), body_line: 1, links: Vec::new() };
    }
    let body = answer["body"].as_str().unwrap_or_default();
    let title = answer["front_matter"]["title"].as_str().unwrap_or_else(|| listing.title(path));
    let header = reader::Header {
        title: Some(title.to_owned()).filter(|title| !crate::drive_view::starts_with_heading(body, title)),
        updated: None,
        rows: reader::front_matter_rows(answer.get("front_matter")),
    };
    let folder = path.rsplit_once('/').map_or("", |(folder, _)| folder);
    Text {
        state,
        markdown: reader::document(&header, body),
        header: reader::with_header(&header, "").len(),
        body: body.to_owned(),
        body_line: answer["body_line"].as_u64().and_then(|line| u32::try_from(line).ok()).unwrap_or(1),
        links: listing.links(folder, body, share),
    }
}

#[cfg(test)]
mod tests {
    use std::sync::{Arc, Mutex};

    use gpui::{Entity, TestAppContext, VisualTestContext};
    use ktrlr_proto::{ErrorKind, RpcError};
    use serde_json::{Value, json};

    use super::{DocumentsView, Listing, MAX_DEPTH, MAX_FOLDERS, State, beside, text_of};
    use crate::daemon;
    use crate::sessions::calls::SessionCalls;
    use crate::ui::Load;

    /// A daemon that holds one joined share's documents.
    #[derive(Default)]
    struct Daemon {
        list: Mutex<Value>,
        document: Mutex<Option<Result<Value, RpcError>>>,
        calls: Mutex<Vec<(String, Value)>>,
    }

    impl SessionCalls for Daemon {
        fn risk(&self, _: &str) -> Result<crate::session_risk::Risk, String> {
            Err("not a session".to_owned())
        }

        fn lifecycle(&self, command: &str, params: Value) -> Result<Value, RpcError> {
            self.calls.lock().unwrap().push((command.to_owned(), params));
            match command {
                "share.joined_documents" => Ok(self.list.lock().unwrap().clone()),
                _ => self.document.lock().unwrap().clone().unwrap_or_else(|| Ok(json!({ "state": "loading" }))),
            }
        }
    }

    impl Daemon {
        fn reads(&self) -> Vec<String> {
            self.calls.lock().unwrap().iter().filter(|(op, _)| op == "share.joined_document").map(|(_, params)| params["document"].as_str().unwrap().to_owned()).collect()
        }

        fn holds(&self, document: Value) {
            *self.document.lock().unwrap() = Some(Ok(document));
        }
    }

    fn row(id: &str, folder: &str, name: &str, title: &str) -> Value {
        json!({ "id": id, "folder": folder, "name": name, "title": title, "kind": if name.ends_with(".html") { "html" } else { "markdown" } })
    }

    fn list() -> Value {
        json!({ "documents": [row("d-1", "", "readme.md", "Read me"), row("d-2", "plans/old", "a.md", "Plan A"), row("d-3", "plans", "b.md", "Plan B")], "left_out": 0 })
    }

    fn joined(id: &str, revision: u64, parts: Value) {
        daemon::apply_joined_for_test(
            "local",
            json!({ "id": id, "machine": "local", "state": "live", "host": "Priya", "agent": "claude", "parts": parts, "documents_revision": revision, "created_at": 1 }),
        );
    }

    fn open<'a>(cx: &'a mut TestAppContext, id: &str, daemon: &Arc<Daemon>) -> (Entity<DocumentsView>, &'a mut VisualTestContext) {
        cx.update(gpui_base::init);
        cx.update(ktrlr_shell::init);
        joined(id, 1, json!(["agent", "documents"]));
        let (share, calls) = (format!("local/{id}"), daemon.clone());
        let (view, cx) = cx.add_window_view(|_, cx| DocumentsView::new(share, calls, cx));
        draw(cx);
        (view, cx)
    }

    fn draw(cx: &mut VisualTestContext) {
        cx.run_until_parked();
        cx.update(|window, cx| window.draw(cx).clear(cx));
    }

    fn drawn(cx: &mut VisualTestContext, id: &'static str) -> bool {
        cx.debug_bounds(id).is_some()
    }

    fn click(cx: &mut VisualTestContext, id: &'static str) {
        let at = cx.debug_bounds(id).unwrap_or_else(|| panic!("{id} is drawn")).center();
        cx.simulate_click(at, Default::default());
        draw(cx);
    }

    fn news(view: &Entity<DocumentsView>, cx: &mut VisualTestContext) {
        view.update(cx, |view, cx| view.follow(cx));
        draw(cx);
    }

    /// `share.joined.document`: the host sent a document.
    fn came(id: &str, view: &Entity<DocumentsView>, cx: &mut VisualTestContext) {
        daemon::apply_event_for_test(json!({ "seq": 1, "machine": "local", "type": "share.joined.document", "data": { "machine": "local", "joined": id, "document": "d-1" } }));
        news(view, cx);
    }

    fn state(view: &Entity<DocumentsView>, cx: &mut VisualTestContext) -> Option<State> {
        view.read_with(cx, |view, _| match view.open.as_ref()?.shown {
            Load::Ready(state) => Some(state),
            _ => None,
        })
    }

    #[test]
    fn the_list_is_a_tree_with_each_folder_once_and_a_strangers_doubles_and_deep_folders_left_out() {
        let deep = vec!["x"; MAX_DEPTH + 1].join("/");
        let mut answer = list();
        answer["documents"].as_array_mut().unwrap().extend([row("d-9", "", "readme.md", "Twice"), row("d-8", &deep, "z.md", "Deep")]);
        answer["left_out"] = json!(4);
        let listing = Listing::of(&answer);
        let paths: Vec<&str> = listing.entries.iter().map(|entry| entry.path.as_str()).collect();
        assert_eq!(paths, ["plans", "plans/old", "plans/old/a.md", "plans/b.md", "readme.md"]);
        assert_eq!((listing.ids["readme.md"].as_str(), listing.left_out), ("d-1", 5));
    }

    #[test]
    fn a_list_of_folders_without_end_makes_a_tree_of_a_bounded_size() {
        let documents: Vec<Value> = (0..400).map(|n| row(&format!("d-{n}"), &vec![format!("f{n}"); MAX_DEPTH].join("/"), "a.md", "A")).collect();
        let listing = Listing::of(&json!({ "documents": documents, "left_out": 0 }));
        let kept = MAX_FOLDERS / MAX_DEPTH;
        assert_eq!((listing.ids.len(), listing.left_out, listing.entries.len()), (kept, 400 - kept, kept * (MAX_DEPTH + 1)));
    }

    #[gpui::test]
    fn a_list_that_is_on_its_way_shows_loading_and_opens_what_was_asked_when_it_comes(cx: &mut TestAppContext) {
        let daemon = Arc::new(Daemon { list: Mutex::new(json!({ "documents": [], "left_out": 0, "listed": false })), ..Daemon::default() });
        let (view, cx) = open(cx, "sj-doc-wait", &daemon);
        view.update(cx, |view, cx| {
            assert!(matches!(view.listing, Load::Loading));
            assert!(view.show("readme.md", cx), "it may still come");
        });
        *daemon.list.lock().unwrap() = list();
        joined("sj-doc-wait", 2, json!(["agent", "documents"]));
        news(&view, cx);
        assert_eq!(daemon.reads(), ["d-1"]);
        assert!(!view.update(cx, |view, cx| view.show("none.md", cx)));
    }

    #[test]
    fn a_changed_heading_is_not_drawn_under_the_old_title() {
        let mut answer = list();
        answer["documents"][0]["title"] = json!("Plan B");
        let text = text_of(&json!({ "state": "ready", "body": "# Plan B\n" }), &Listing::of(&answer), "readme.md", "local/sj-1");
        assert_eq!(text.markdown.matches("Plan B").count(), 1, "{}", text.markdown);
    }

    #[test]
    fn a_link_leads_only_to_a_document_of_the_list() {
        let listing = Listing::of(&list());
        let body = "[[a]] [[plans/b|B]] [[readme.md#top]] [[secret]] [up](../b.md) [out](../../../etc/hosts) [gone](c.md) [site](https://example.com) [abs](/etc/hosts)";
        let mut links = listing.links("plans/old", body, "local/sj-1");
        links.sort_by(|a, b| a.0.cmp(&b.0));
        let links: Vec<(&str, Option<&str>)> = links.iter().map(|(url, target)| (url.as_str(), target.as_ref().map(|target| target.path.as_str()))).collect();
        assert_eq!(
            links,
            [
                ("../../../etc/hosts", None),
                ("../b.md", Some("plans/b.md")),
                ("c.md", None),
                ("wiki:a", Some("plans/old/a.md")),
                ("wiki:plans/b", Some("plans/b.md")),
                ("wiki:readme.md#top", Some("readme.md")),
                ("wiki:secret", None),
            ]
        );
        assert_eq!(beside("plans", "..%2F..%2Fx.md"), None, "an escaped way up is a way up");
    }

    #[gpui::test]
    fn a_document_loads_shows_and_shows_again_when_the_host_changes_it(cx: &mut TestAppContext) {
        let daemon = Arc::new(Daemon { list: Mutex::new(list()), ..Daemon::default() });
        let (view, cx) = open(cx, "sj-doc-open", &daemon);
        assert!(drawn(cx, "share-documents-note"), "no document is open yet");
        click(cx, "share-documents-row-readme.md");
        assert_eq!((daemon.reads(), state(&view, cx)), (vec!["d-1".to_owned()], Some(State::Loading)), "it asks by the id and never by a path");

        daemon.holds(json!({ "state": "ready", "body": "# Read me\n\nfirst\n", "revision": 1 }));
        came("sj-doc-open", &view, cx);
        assert_eq!(state(&view, cx), Some(State::Ready));
        assert!(drawn(cx, "share-documents-reader"));
        let reader = view.read_with(cx, |view, _| view.markdown.clone().unwrap());

        daemon.holds(json!({ "state": "ready", "body": "# Read me\n\nsecond\n", "revision": 2 }));
        came("sj-doc-open", &view, cx);
        assert_eq!(view.read_with(cx, |view, _| view.markdown.clone().unwrap()), reader, "a change keeps the reader, and with it the place");
        let reads = daemon.reads().len();
        news(&view, cx);
        assert_eq!(daemon.reads().len(), reads, "news of something else reads nothing");
    }

    #[gpui::test]
    fn documents_switched_off_take_the_open_one_away_and_the_pane_says_so(cx: &mut TestAppContext) {
        let daemon = Arc::new(Daemon { list: Mutex::new(list()), ..Daemon::default() });
        daemon.holds(json!({ "state": "ready", "body": "secret", "revision": 1 }));
        let (view, cx) = open(cx, "sj-doc-off", &daemon);
        click(cx, "share-documents-row-readme.md");
        assert!(drawn(cx, "share-documents-reader"));

        joined("sj-doc-off", 2, json!(["agent"]));
        news(&view, cx);
        assert!(drawn(cx, "share-documents-off") && !drawn(cx, "share-documents-reader") && !drawn(cx, "share-documents-tree"));
        view.read_with(cx, |view, _| assert!(view.open.is_none() && view.markdown.is_none() && matches!(view.listing, Load::Loading), "the text is not kept"));

        *daemon.list.lock().unwrap() = json!({ "documents": [row("d-7", "", "readme.md", "Read me")], "left_out": 0 });
        joined("sj-doc-off", 3, json!(["agent", "documents"]));
        news(&view, cx);
        click(cx, "share-documents-row-readme.md");
        assert_eq!(daemon.reads().last().map(String::as_str), Some("d-7"), "on again: the new id, never the old one");
    }

    #[gpui::test]
    fn a_document_without_a_text_says_why_and_an_id_the_list_lost_is_gone(cx: &mut TestAppContext) {
        let daemon = Arc::new(Daemon { list: Mutex::new(list()), ..Daemon::default() });
        let (view, cx) = open(cx, "sj-doc-why", &daemon);
        click(cx, "share-documents-row-readme.md");
        for (word, shown) in [("too_big", State::TooBig), ("html", State::Html), ("gone", State::Gone), ("unreadable", State::Unreadable), ("a later word", State::Unreadable)] {
            daemon.holds(json!({ "state": word, "body": "", "revision": 1 }));
            came("sj-doc-why", &view, cx);
            assert_eq!(state(&view, cx), Some(shown), "{word}");
            assert!(drawn(cx, "share-documents-note") && !drawn(cx, "share-documents-reader"), "{word}");
        }
        *daemon.document.lock().unwrap() = Some(Err(RpcError::new(ErrorKind::NotFound, "no such document")));
        came("sj-doc-why", &view, cx);
        assert_eq!(state(&view, cx), Some(State::Gone));
    }

    #[gpui::test]
    fn a_failed_read_is_asked_again_at_the_next_news_and_not_at_once(cx: &mut TestAppContext) {
        let daemon = Arc::new(Daemon { list: Mutex::new(list()), ..Daemon::default() });
        let (view, cx) = open(cx, "sj-doc-fail", &daemon);
        *daemon.document.lock().unwrap() = Some(Err(RpcError::new(ErrorKind::Unavailable, "the daemon is away")));
        click(cx, "share-documents-row-readme.md");
        assert_eq!(daemon.reads().len(), 1, "a failure is no reason to ask at once");
        daemon.holds(json!({ "state": "ready", "body": "here", "revision": 1 }));
        news(&view, cx);
        assert_eq!((daemon.reads().len(), state(&view, cx)), (2, Some(State::Ready)));
    }

    #[gpui::test]
    fn the_arrows_walk_the_tree_fold_a_folder_and_enter_opens(cx: &mut TestAppContext) {
        let daemon = Arc::new(Daemon { list: Mutex::new(list()), ..Daemon::default() });
        let (view, cx) = open(cx, "sj-doc-keys", &daemon);
        click(cx, "share-documents-row-plans");
        assert!(!drawn(cx, "share-documents-row-plans/b.md"), "a click folds the folder");
        click(cx, "share-documents-row-plans");
        cx.simulate_keystrokes("home left");
        draw(cx);
        assert!(!drawn(cx, "share-documents-row-plans/b.md"), "Left folds it too");
        cx.simulate_keystrokes("right down down down enter");
        draw(cx);
        assert_eq!(view.read_with(cx, |view, _| view.open.as_ref().map(|open| open.path.clone())), Some("plans/b.md".to_owned()));
    }

    #[gpui::test]
    fn the_button_puts_the_list_away_and_back(cx: &mut TestAppContext) {
        let daemon = Arc::new(Daemon { list: Mutex::new(list()), ..Daemon::default() });
        let (view, cx) = open(cx, "sj-doc-tree", &daemon);
        let before = view.read_with(cx, |view, _| view.tree.hidden());
        click(cx, "share-documents-toggle");
        assert_eq!(drawn(cx, "share-documents-tree"), before);
        click(cx, "share-documents-toggle");
        assert_eq!(drawn(cx, "share-documents-tree"), !before);
    }
}
