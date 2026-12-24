//! A person's comments on a Markdown document or an image in the Drive reader: a column at the reader's right edge
//! with one card per comment, a Comment button at the end of a selection, a composer that floats beside the selection
//! (or under a box drawn on an image, `picture`), and marks over the commented text. The comments live in the
//! daemon (`drive.comments`, `drive.comment`, `drive.uncomment`), on the document's machine; the view holds the
//! last reply and reads again when the document changes, after each write and on `drive.comments_changed`.

use crate::ui::tokens;
use std::collections::HashSet;
use std::ops::Range;

use gpui::prelude::FluentBuilder as _;
use gpui::*;
use gpui_base::input::{InputEvent, TextareaState};
use gpui_base::{RangeHighlight, RenderedText, TextViewSelection};
use serde_json::{Value, json};

use super::data::{CloudPost, CloudThread, DocComment, DocComments, Kind, NewComment, PageAnchor, Region, SendCommentsError, SentComments, WriteError};
use super::dialogs::{DialogEvent, SendToAgentDialog};
use super::web::bridge::{self, PageElement, PageMessage, PageSelection};
use super::{DialogEntity, DialogOp, DriveEvent, DriveView, Load, Reply, actions, header, reader, search};
use crate::settings::{color as c, z};
use crate::ui::side_width::{Side, SideWidth, Size, Spec};
use crate::ui::{self, Icon, Tone};

const COLUMN: Spec = Spec { key: "drive.comments", side: Side::Right, default: Size::Px(300.0), min: 240.0, max_share: 0.5 };
const NOT_COMMENTABLE: &str = "Only Markdown documents, HTML pages and images take comments";

/// What the reader has selected, as a comment's quote and the lines it covers.
#[derive(Clone, Debug, PartialEq)]
pub(super) struct Quoted {
    pub quote: String,
    /// 1-based lines of the body, first and last.
    pub lines: (u32, u32),
}

/// The selection `range` of the reader's source (a header block, then the body, which starts at `prefix`) as a
/// quote of the body with its lines. Surrounding white space is left out, so the quote reads as it was selected
/// and its last character is on its last line. None when nothing but the header or white space is selected.
pub(super) fn quoted(body: &str, source: Range<usize>, prefix: usize) -> Option<Quoted> {
    let start = source.start.saturating_sub(prefix).min(body.len());
    let end = source.end.saturating_sub(prefix).min(body.len());
    let selected = body.get(start..end)?;
    let picked = selected.trim();
    let start = start + selected.len() - selected.trim_start().len();
    let end = start + picked.len();
    let last = end - picked.chars().next_back()?.len_utf8();
    let line = |at: usize| body[..at].matches('\n').count() as u32 + 1;
    Some(Quoted { quote: picked.to_owned(), lines: (line(start), line(last)) })
}

/// A theme colour as CSS, for the page's marks.
fn css(color: gpui::Hsla) -> String {
    let rgba: gpui::Rgba = color.into();
    let byte = |v: f32| (v.clamp(0.0, 1.0) * 255.0).round() as u8;
    format!("rgba({},{},{},{:.3})", byte(rgba.r), byte(rgba.g), byte(rgba.b), rgba.a)
}

/// Where a comment sits in the document now.
#[derive(Clone, Debug, PartialEq)]
pub(super) enum Place {
    /// On the whole document.
    Whole,
    /// Its quote's first occurrence in the body.
    At(Range<usize>),
    /// Its quote is no longer in the body.
    Outdated,
    /// A rectangle of an image.
    Region(Region),
    /// Its mark's top on an HTML document's page, in page pixels, as the page's script reported it; infinite until it
    /// reports.
    Page(f32),
}

/// What an HTML document's page reported of the shown comments: where each mark is, and the ones it no longer has.
#[derive(Clone, Debug, Default, PartialEq)]
pub(super) struct PagePlaces {
    pub placed: std::collections::HashMap<String, f32>,
    pub outdated: std::collections::HashSet<String>,
}

/// The comments in the order the column lists them on an HTML document: those on the whole document, then by where
/// the page drew their marks, then those not reported yet, then the outdated ones.
pub(super) fn arrange_page<'a>(comments: &[&'a DocComment], page: &PagePlaces) -> Vec<Placed<'a>> {
    let mut placed: Vec<Placed<'a>> = comments
        .iter()
        .map(|comment| {
            let place = if comment.quote.is_empty() && comment.anchor.is_none() {
                Place::Whole
            } else if page.outdated.contains(&comment.id) {
                Place::Outdated
            } else {
                Place::Page(page.placed.get(&comment.id).copied().unwrap_or(f32::INFINITY))
            };
            Placed { comment, place }
        })
        .collect();
    let rank = |place: &Place| match place {
        Place::Whole => (0, 0.0),
        Place::Page(y) => (1, *y),
        _ => (2, 0.0),
    };
    placed.sort_by(|a, b| {
        let (a, b) = (rank(&a.place), rank(&b.place));
        a.0.cmp(&b.0).then(a.1.total_cmp(&b.1))
    });
    placed
}

#[derive(Debug, PartialEq)]
pub(super) struct Placed<'a> {
    pub comment: &'a DocComment,
    pub place: Place,
}

/// The comments in the order the column lists them: an image's regions, then those on the whole document, then by
/// where the quote is in the body, then the outdated ones, each group in the order given. Regions come first so their
/// numbers are those of the daemon's marked copy, which numbers regions alone. The first occurrence of a quote is used
/// because the daemon's lines count the file with its front matter, which the reader does not have.
pub(super) fn arrange<'a>(comments: &[&'a DocComment], body: &str) -> Vec<Placed<'a>> {
    let mut placed: Vec<Placed<'a>> = comments
        .iter()
        .map(|comment| {
            let place = if let Some(region) = comment.region {
                Place::Region(region)
            } else if comment.quote.is_empty() {
                Place::Whole
            } else {
                match body.find(&comment.quote) {
                    Some(at) => Place::At(at..at + comment.quote.len()),
                    None => Place::Outdated,
                }
            };
            Placed { comment, place }
        })
        .collect();
    placed.sort_by_key(|p| match &p.place {
        Place::Region(_) => (0, 0),
        Place::Whole => (0, 1),
        Place::At(range) => (1, range.start),
        Place::Page(_) | Place::Outdated => (2, 0),
    });
    placed
}

pub(super) struct Composer {
    pub(super) input: Entity<TextareaState>,
    quote: String,
    lines: Option<(u32, u32)>,
    /// The box drawn on an image that a new comment covers.
    region: Option<Region>,
    /// Where on an HTML document's page a new comment is.
    anchor: Option<PageAnchor>,
    /// The draft comment being changed: its card holds the editor in place of its text.
    editing: Option<String>,
    /// The Ktrlr Cloud thread being answered: its card holds the editor, and saving posts the reply to the server.
    reply: Option<String>,
    /// Where a new comment's composer floats, as Hive's does: by the selection, moved by its header.
    float: Option<Float>,
    pub(super) error: Option<String>,
    pub(super) saving: bool,
    _submit: Subscription,
}

/// A floating composer's place in window coordinates: where it opened, plus how far it was dragged.
#[derive(Clone, Copy, Debug)]
pub(super) struct Float {
    at: Point<Pixels>,
    /// Opens above `at`, as the Comment button does after an upward drag.
    above: bool,
    offset: Point<Pixels>,
    /// The pointer minus `offset` while the header is held.
    held: Option<Point<Pixels>>,
}

/// From the point a selection ends to the Comment button's near edge: past the rest of that line in reader text and
/// headings.
const PICK_GAP: f32 = ui::selection_button::GAP;
const FLOAT_WIDTH: f32 = 360.0;

impl Composer {
    #[cfg(test)]
    pub(super) fn quote_for_test(&self) -> &str {
        &self.quote
    }

    #[cfg(test)]
    pub(super) fn lines_for_test(&self) -> Option<(u32, u32)> {
        self.lines
    }

    pub(super) fn region(&self) -> Option<Region> {
        self.region
    }
}

/// What the view keeps of a document's comments.
pub(super) struct Comments {
    /// The document the rest is about, as (project, path). None for anything that takes no comments.
    key: Option<(String, String)>,
    pub(super) data: DocComments,
    pub(super) composer: Option<Composer>,
    /// The selection the floating Comment button comments on.
    pub(super) pick: Option<Pick>,
    /// On an HTML document: the page's selection, which the Comment button comments on.
    pub(super) page_pick: Option<PageSelection>,
    /// On an HTML document: the page is in pick mode, where a click on an element comments on it.
    pub(super) picking: bool,
    /// On an HTML document: where the page drew the marks.
    pub(super) page: PagePlaces,
    /// The last mark call sent to the page, so a frame that changed nothing sends nothing.
    page_call: std::cell::RefCell<Option<String>>,
    /// The comment whose card was clicked last: its mark in the text is the stronger one.
    pub(super) active: Option<String>,
    /// The `drive.comments_changed` count when the comments were last read.
    seen: u64,
    /// The Ktrlr Cloud threads whose resolve or reopen is on its way: their link fades until it lands.
    pub(super) resolving: HashSet<String>,
    /// The last read of the comments failed: the next daemon news reads them again.
    pub(super) failed: bool,
    /// Sent reviews show, read-only, under the draft. Off for each document opened: once sent, a review is history.
    pub(super) history: bool,
    /// The marks must be set again even for the text they were set for.
    pub(super) dirty: bool,
    /// The rendered text the marks were last set for.
    painted: Option<RenderedText>,
    scroll: ScrollHandle,
    pub(super) width: SideWidth,
    /// What was set last, for tests: the reader's state does not expose its highlights.
    #[cfg(test)]
    marks: (Vec<Range<usize>>, Vec<Range<usize>>),
    #[cfg(test)]
    term_marks: Vec<Range<usize>>,
}

impl Comments {
    pub(super) fn new() -> Comments {
        Comments {
            key: None,
            data: DocComments::default(),
            composer: None,
            pick: None,
            page_pick: None,
            picking: false,
            page: PagePlaces::default(),
            page_call: Default::default(),
            active: None,
            resolving: HashSet::new(),
            seen: 0,
            failed: false,
            history: false,
            dirty: true,
            painted: None,
            scroll: ScrollHandle::new(),
            width: SideWidth::load(COLUMN),
            #[cfg(test)]
            marks: Default::default(),
            #[cfg(test)]
            term_marks: Vec::new(),
        }
    }

    fn reset(&mut self, key: Option<(String, String)>) {
        self.key = key;
        self.failed = false;
        self.history = false;
        self.data = DocComments::default();
        self.composer = None;
        self.pick = None;
        self.page_pick = None;
        self.picking = false;
        self.page = PagePlaces::default();
        self.page_call.replace(None);
        self.active = None;
        self.resolving.clear();
        self.dirty = true;
    }

    /// The open document moved: its comments, and one being typed, go along. The comments can still be those of the document shown before it.
    pub(super) fn follow(&mut self, from: &str, to: &str) {
        if let Some((_, shown)) = self.key.as_mut().filter(|(_, shown)| shown == from) {
            to.clone_into(shown);
        }
    }

    pub(super) fn mark_dirty(&mut self) {
        self.dirty = true;
    }

    fn visible(&self) -> bool {
        self.key.is_some() && (self.shown().next().is_some() || !self.data.cloud.is_empty())
    }

    /// The comments the reader shows: the draft, and the sent ones while the history is on.
    pub(super) fn shown(&self) -> impl Iterator<Item = &DocComment> {
        self.data.draft.iter().chain(self.data.sent.iter().filter(|_| self.history))
    }
}

/// A settled selection in the reader and where it ended, for the Comment button that floats there.
pub(super) struct Pick {
    pub(super) quoted: Quoted,
    /// Where the selection ended, in window coordinates, when the reader was scrolled to `scroll`.
    pub(super) at: Point<Pixels>,
    scroll: Point<Pixels>,
    /// The person dragged upward, so the selection lies below `at` and the button goes above it.
    above: bool,
}

enum Call {
    Add(NewComment),
    Remove(String),
    Discard,
}

enum CloudCall {
    Reply { thread: String, text: String },
    Resolve { thread: String, reopen: bool },
}

/// Where a Ktrlr Cloud thread's quote is in the body; None for a thread on the whole document or one whose text is gone.
fn cloud_place(thread: &CloudThread, body: &str) -> Option<Range<usize>> {
    if thread.outdated || thread.quote.is_empty() {
        return None;
    }
    body.find(&thread.quote).map(|at| at..at + thread.quote.len())
}

impl DriveView {
    pub(super) fn can_comment(&self) -> bool {
        self.file.is_none() && self.comments.key.is_some() && (self.markdown_body().is_some() || self.shows_image() || self.shows_page())
    }

    /// An HTML document in a web view: where there is none, its source shows and takes no comments.
    pub(super) fn shows_page(&self) -> bool {
        self.web.is_some() && matches!(&self.document, Some(Load::Ready(doc)) if doc.kind == Kind::Html)
    }

    fn shows_image(&self) -> bool {
        matches!(&self.document, Some(Load::Ready(doc)) if doc.kind == Kind::Image)
    }

    /// Follows the shown document: its comments are read when it is a Markdown document of a project that is not the
    /// one they are for, and dropped when nothing is shown that takes any.
    pub(super) fn sync_comments(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let want = match (&self.project, &self.path, &self.document) {
            (Some(project), Some(path), Some(Load::Ready(doc))) if matches!(doc.kind, Kind::Markdown | Kind::Image | Kind::Html) && self.file.is_none() && doc.path == *path => {
                Some((project.clone(), path.clone()))
            }
            _ => None,
        };
        if want == self.comments.key {
            return;
        }
        self.comments.reset(want);
        self.paint_marks(cx);
        self.fetch_comments(window, cx);
    }

    pub(super) fn forget_comments(&mut self, cx: &mut Context<Self>) {
        self.document_held = false;
        self.comments.reset(None);
        self.paint_marks(cx);
    }

    /// Reads the shown document's comments again when the daemon has said they changed, and on any news while the
    /// last read failed: the daemon's answer to the app's connect is news.
    pub(super) fn comments_event(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some((project, path)) = &self.comments.key else { return };
        if crate::daemon::drive_comment_changes(project, path) != self.comments.seen || self.comments.failed {
            self.fetch_comments(window, cx);
        }
    }

    pub(super) fn fetch_comments(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some((project, path)) = self.comments.key.clone() else { return };
        self.comments.seen = crate::daemon::drive_comment_changes(&project, &path);
        // Not asked again on the next news while this read runs; its answer says whether it failed.
        self.comments.failed = false;
        let asked = (project.clone(), path.clone());
        self.load(
            window,
            cx,
            move |b| b.comments(&project, &path),
            move |this, result, _, cx| {
                if this.comments.key.as_ref() != Some(&asked) {
                    return;
                }
                // A failed read keeps what is shown: the next daemon news tries again.
                this.comments.failed = result.is_err();
                match result {
                    Ok(data) => this.set_comments(data, cx),
                    Err(e) => tracing::debug!(project = %asked.0, path = %asked.1, error = %e.message, "cannot read the document's comments"),
                }
            },
        );
    }

    fn set_comments(&mut self, data: DocComments, cx: &mut Context<Self>) {
        self.free_composer(&data, cx);
        self.comments.data = data;
        self.comments.dirty = true;
        self.paint_marks(cx);
        cx.notify();
    }

    /// The card that holds the editor is not in `data`: the editor floats where the cards were, with what was typed. The edit of a draft comment
    /// that was sent or deleted becomes a new comment on the same text, or closes when nothing was changed in it.
    fn free_composer(&mut self, data: &DocComments, cx: &App) {
        let Some(composer) = self.comments.composer.as_mut().filter(|c| c.float.is_none()) else { return };
        if let Some(id) = composer.editing.clone() {
            if data.draft.iter().any(|c| c.id == id) {
                return;
            }
            if let Some(comment) = self.comments.data.draft.iter().find(|c| c.id == id) {
                if composer.input.read(cx).value() == comment.text.as_str() {
                    self.comments.composer = None;
                    return;
                }
                composer.quote.clone_from(&comment.quote);
                composer.lines = comment.lines;
                composer.region = comment.region;
                composer.anchor.clone_from(&comment.anchor);
            }
            composer.editing = None;
        } else if let Some(thread) = composer.reply.clone() {
            if data.cloud.iter().any(|t| t.thread == thread) {
                return;
            }
            if let Some(thread) = self.comments.data.cloud.iter().find(|t| t.thread == thread) {
                composer.quote.clone_from(&thread.quote);
            }
        } else {
            return;
        }
        let at = self.comments.scroll.bounds().origin;
        self.float_composer(Some(at), false);
    }

    fn run_comment(&mut self, call: Call, window: &mut Window, cx: &mut Context<Self>, done: impl FnOnce(&mut Self, Result<DocComments, WriteError>, &mut Window, &mut Context<Self>) + 'static) {
        let Some((project, path)) = self.comments.key.clone() else { return };
        let asked = (project.clone(), path.clone());
        self.load(
            window,
            cx,
            move |b| match call {
                Call::Add(comment) => b.comment(&project, &path, &comment),
                Call::Remove(id) => b.uncomment(&project, &path, &id),
                Call::Discard => b.discard_comments(&project, &path),
            },
            move |this, result, window, cx| {
                if this.comments.key.as_ref() == Some(&asked)
                    && let Ok(data) = &result
                {
                    this.comments.seen = crate::daemon::drive_comment_changes(&asked.0, &asked.1);
                    this.set_comments(data.clone(), cx);
                }
                done(this, result, window, cx);
            },
        );
    }

    /// What the reader has selected in the body, if anything.
    pub(super) fn selection(&self, cx: &App) -> Option<Quoted> {
        let range = self.markdown.as_ref()?.read(cx).selected_source_range()?;
        self.quoted_source(range, cx)
    }

    /// A range of the reader's source as a quote of the shown document's body.
    fn quoted_source(&self, range: Range<usize>, cx: &App) -> Option<Quoted> {
        let (Some(state), Some(Load::Ready(doc))) = (&self.markdown, &self.document) else { return None };
        let prefix = reader::with_header(&header(doc), "").len();
        // The selection belongs to the text of the last parse, which trails a document that was just read again.
        if state.read(cx).rendered_text().source().len() != reader::document(&header(doc), &doc.body).len() {
            return None;
        }
        quoted(&doc.body, range, prefix)
    }

    /// The reader's text was parsed or its state changed: sets the marks.
    pub(super) fn reader_changed(&mut self, cx: &mut Context<Self>) {
        self.paint_marks(cx);
    }

    /// A selection settled in the reader, or went: the Comment button floats at its end while there is one.
    pub(super) fn reader_selected(&mut self, selection: Option<&TextViewSelection>, cx: &mut Context<Self>) {
        let pick = selection.and_then(|selection| {
            let quoted = self.quoted_source(selection.source_range.clone()?, cx)?;
            let state = self.markdown.as_ref()?.read(cx);
            let bounds = state.bounds();
            // A drag released past the reader (over the comments column, past the window's edge) keeps the button
            // in the reader, at the nearest point to the release.
            let at = selection.position.unwrap_or_else(|| bounds.center());
            let at = point(
                at.x.clamp(bounds.left() + z(8.0), (bounds.right() - z(120.0)).max(bounds.left() + z(8.0))),
                at.y.clamp(bounds.top() + z(8.0), (bounds.bottom() - z(40.0)).max(bounds.top() + z(8.0))),
            );
            let above = selection.anchor.zip(selection.position).is_some_and(|(anchor, end)| end.y < anchor.y - z(4.0));
            Some(Pick { quoted, at, scroll: state.list_state().scroll_px_offset_for_scrollbar(), above })
        });
        if pick.is_some() || self.comments.pick.is_some() {
            self.comments.pick = pick.filter(|_| self.can_comment());
            cx.notify();
        }
    }

    /// The first use of each glossary term in each section, as a dotted underline with its
    /// definition on hover. The marks paint over the source as it is, so comments and search keep
    /// their offsets.
    fn term_marks(&self, body: &str, prefix: usize, rendered: &RenderedText) -> Vec<RangeHighlight> {
        if self.terms.is_empty() {
            return Vec::new();
        }
        let entries: Vec<ktrlr_proto::glossary::Entry> =
            self.terms.iter().map(|t| ktrlr_proto::glossary::Entry { term: t.term.clone(), aliases: t.aliases.clone(), def: t.short.clone(), ..Default::default() }).collect();
        crate::markdown::glossary::source_marks(body, &entries)
            .into_iter()
            .filter_map(|(start, end, entry)| {
                let range = rendered.range_for_source(prefix + start..prefix + end)?;
                Some(RangeHighlight::new(range, gpui::transparent_black()).underline(c("dim")).tooltip(crate::markdown::glossary::url(entry)))
            })
            .collect()
    }

    /// Sets the reader's highlights: the commented quotes and the words a search opened the document with. This is the
    /// only place that sets them, so neither clobbers the other. The reader's rendered text follows its last landed
    /// parse, so this waits until that parse is of the text this view holds.
    pub(super) fn paint_marks(&mut self, cx: &mut Context<Self>) {
        let (Some(state), Some(Load::Ready(doc))) = (&self.markdown, &self.document) else { return };
        if doc.kind != Kind::Markdown {
            return;
        }
        let state = state.clone();
        let rendered = state.read(cx).rendered_text();
        if !self.comments.dirty && self.comments.painted.as_ref() == Some(&rendered) {
            return;
        }
        if rendered.source() != reader::document(&header(doc), &doc.body) {
            return;
        }
        let prefix = reader::with_header(&header(doc), "").len();
        let path = doc.path.clone();
        let finds = match &self.find {
            Some(find) if find.is_for(&path) => search::find_ranges(rendered.as_str(), &find.terms),
            _ => Vec::new(),
        };
        let shown = self.project.clone().map(|project| (project, path.clone()));
        let comments: Vec<&DocComment> = if self.comments.key == shown { self.comments.data.draft.iter().collect() } else { Vec::new() };
        let active = self.comments.active.clone();
        let drafts = arrange(&comments, &doc.body).into_iter().filter_map(|p| match p.place {
            Place::At(at) => Some((at, active.as_deref() == Some(p.comment.id.as_str()))),
            _ => None,
        });
        // An open thread marks its quote as a draft comment does; a resolved one only while its card is the active one.
        let threads: &[CloudThread] = if self.comments.key == shown { &self.comments.data.cloud } else { &[] };
        let cloud = threads.iter().filter_map(|t| {
            let picked = active.as_deref() == Some(t.thread.as_str());
            (t.resolved_by.is_none() || picked).then(|| cloud_place(t, &doc.body)).flatten().map(|at| (at, picked))
        });
        let (marks, strong): (Vec<Range<usize>>, Vec<bool>) = drafts.chain(cloud).filter_map(|(at, strong)| Some((rendered.range_for_source(prefix + at.start..prefix + at.end)?, strong))).unzip();
        let first_find = finds.first().cloned().filter(|_| self.find.as_ref().is_some_and(|f| !f.applied));
        let terms = self.term_marks(&doc.body, prefix, &rendered);
        #[cfg(test)]
        let term_ranges: Vec<Range<usize>> = terms.iter().map(RangeHighlight::range).collect();
        let highlights = terms
            .into_iter()
            .chain(marks.iter().zip(&strong).map(|(r, strong)| RangeHighlight::new(r.clone(), c(if *strong { "comment_mark_active" } else { "comment_mark" }))))
            .chain(finds.iter().map(|r| RangeHighlight::new(r.clone(), c("search_match"))));
        let set = state.update(cx, |state, cx| {
            state.set_range_highlights(highlights, cx).ok()?;
            if let Some(first) = first_find {
                state.reveal_range(first, cx).ok();
            }
            Some(())
        });
        if set.is_none() {
            return;
        }
        self.comments.painted = Some(rendered);
        self.comments.dirty = false;
        #[cfg(test)]
        {
            self.comments.marks = (marks, finds.clone());
            self.comments.term_marks = term_ranges;
        }
        if let Some(find) = &mut self.find
            && find.is_for(&path)
        {
            find.applied = true;
            #[cfg(test)]
            {
                find.painted = finds;
            }
        }
    }

    #[cfg(test)]
    pub(super) fn term_marks_painted(&self) -> Vec<Range<usize>> {
        self.comments.term_marks.clone()
    }

    #[cfg(test)]
    pub(super) fn comment_marks(&self) -> (Vec<Range<usize>>, Vec<Range<usize>>) {
        self.comments.marks.clone()
    }

    /// The `c` key: on the reader's selection, by the Comment button when it shows. Feedback on the whole document
    /// goes in Send's note.
    pub(super) fn open_composer_here(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(selection) = self.selection(cx) else { return };
        let above = self.comments.pick.as_ref().is_some_and(|pick| pick.above);
        let at = self.pick_point(cx).or_else(|| Some(self.markdown.as_ref()?.read(cx).bounds().top_center() + point(px(-FLOAT_WIDTH / 2.0), z(60.0))));
        self.open_composer(selection.quote, Some(selection.lines), None, window, cx);
        self.float_composer(at, above);
    }

    /// The floating Comment button: on the selection it floats at, with the composer beside it.
    fn comment_on_pick(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.page_pick_point().is_some() {
            let Some(pick) = self.comments.page_pick.take() else { return };
            self.comment_on_page(pick, window, cx);
            return;
        }
        let at = self.pick_point(cx);
        if let Some(Pick { quoted, above, .. }) = self.comments.pick.take() {
            self.open_composer(quoted.quote, Some(quoted.lines), None, window, cx);
            self.float_composer(at, above);
        }
    }

    fn float_composer(&mut self, at: Option<Point<Pixels>>, above: bool) {
        if let (Some(composer), Some(at)) = (&mut self.comments.composer, at) {
            composer.float = Some(Float { at, above, offset: Point::default(), held: None });
        }
    }

    fn comment_on_page(&mut self, pick: PageSelection, window: &mut Window, cx: &mut Context<Self>) {
        let at = self.page_point(&pick);
        let above = pick.up;
        self.open_composer(pick.quote, None, None, window, cx);
        if let Some(composer) = &mut self.comments.composer {
            composer.anchor = Some(PageAnchor { selector: pick.selector, tag: pick.tag, prefix: pick.prefix, suffix: pick.suffix });
        }
        self.float_composer(at.map(|(at, _)| at), above);
    }

    /// Where the Comment button goes for the page's selection, in window coordinates, and whether it goes above.
    fn page_pick_point(&self) -> Option<(Point<Pixels>, bool)> {
        self.page_point(self.comments.page_pick.as_ref()?)
    }

    /// The script gives page pixels from the web view's corner; the view draws them at ktrlr's zoom.
    fn page_point(&self, pick: &PageSelection) -> Option<(Point<Pixels>, bool)> {
        let bounds = self.web_bounds.get()?;
        let zoom = crate::settings::zoom();
        let r = pick.rect;
        let (x, y) = if pick.up { (r.x, r.y) } else { (r.x + r.w, r.y + r.h / 2.0) };
        let at = bounds.origin + point(px(x * zoom), px(y * zoom));
        bounds.contains(&at).then_some((at, pick.up))
    }

    /// A message of the HTML page's comment script. It arrives from WebKit's delegate, so the view handles it on the
    /// next turn.
    pub(super) fn page_message(&mut self, message: PageMessage, window: &mut Window, cx: &mut Context<Self>) {
        match message {
            PageMessage::Ready => {
                self.comments.page_call.replace(None);
                // A page that reloaded lost the script's pick mode.
                self.comments.picking = false;
                cx.notify();
            }
            PageMessage::Selection(selection) => {
                let selection = selection.filter(|_| self.can_comment());
                if selection.is_some() || self.comments.page_pick.is_some() {
                    self.comments.page_pick = selection;
                    cx.notify();
                }
            }
            PageMessage::Placed { placed, outdated } => {
                let page = PagePlaces { placed: placed.into_iter().collect(), outdated: outdated.into_iter().collect() };
                if page != self.comments.page {
                    self.comments.page = page;
                    cx.notify();
                }
            }
            PageMessage::Element(PageElement { quote, selector, tag, rect }) => {
                self.comments.picking = false;
                if self.can_comment() {
                    self.comment_on_page(PageSelection { quote, prefix: String::new(), suffix: String::new(), selector, tag, rect, up: false }, window, cx);
                }
                cx.notify();
            }
            PageMessage::PickEnd => {
                self.comments.picking = false;
                cx.notify();
            }
            PageMessage::CommentKey => {
                if self.can_comment() && self.comments.page_pick.is_some() {
                    self.comment_on_pick(window, cx);
                }
            }
            PageMessage::Mark(id) => {
                if self.comments.shown().any(|c| c.id == id) {
                    self.comments.active = Some(id);
                    cx.notify();
                }
            }
        }
    }

    /// The toggle in the top bar: the page outlines the element under the pointer and a click on one comments on it.
    pub(super) fn toggle_pick_mode(&mut self, cx: &mut Context<Self>) {
        let on = !self.comments.picking;
        self.set_pick_mode(on, cx);
    }

    fn set_pick_mode(&mut self, on: bool, cx: &mut Context<Self>) {
        let Some(web) = self.web.as_ref().filter(|_| self.shows_page() && self.can_comment()) else { return };
        self.comments.picking = on;
        web.surface.comments_call(bridge::pick_call(on));
        cx.notify();
    }

    /// Sends the page the marks of the shown comments when they, the active one or the theme changed.
    pub(super) fn sync_page_marks(&self) {
        let Some(web) = self.web.as_ref().filter(|_| self.shows_page()) else { return };
        let active = self.comments.active.as_deref();
        let shown: Vec<bridge::Shown> = self
            .comments
            .shown()
            .filter(|c| !c.quote.is_empty() || c.anchor.is_some())
            .map(|c| {
                let a = c.anchor.as_ref();
                let text = |f: fn(&PageAnchor) -> &str| a.map(f).unwrap_or_default();
                bridge::Shown { id: &c.id, quote: &c.quote, selector: text(|a| &a.selector), prefix: text(|a| &a.prefix), suffix: text(|a| &a.suffix), active: active == Some(c.id.as_str()) }
            })
            .collect();
        let call = bridge::show_call(&shown, &css(c("comment_mark")), &css(c("comment_mark_active")));
        if self.comments.page_call.borrow().as_deref() != Some(call.as_str()) {
            self.comments.page_call.replace(Some(call.clone()));
            web.surface.comments_call(call);
        }
    }

    /// Where the Comment button is drawn now: its selection's end, moved with the reader's scroll.
    fn pick_point(&self, cx: &App) -> Option<Point<Pixels>> {
        let pick = self.comments.pick.as_ref()?;
        let state = self.markdown.as_ref()?.read(cx);
        let at = pick.at + (state.list_state().scroll_px_offset_for_scrollbar() - pick.scroll);
        state.bounds().contains(&at).then_some(at)
    }

    /// A card was clicked: the reader scrolls to its text, or the image to its box, and marks it as the active one.
    pub(super) fn go_to_comment(&mut self, id: &str, cx: &mut Context<Self>) {
        if self.shows_page() {
            self.comments.active = Some(id.to_owned());
            if let Some(web) = &self.web {
                web.surface.comments_call(bridge::scroll_call(id));
            }
            cx.notify();
            return;
        }
        if let Some(Load::Ready(doc)) = &self.document
            && let (Kind::Image, Some(pixels)) = (doc.kind, doc.pixels)
        {
            let Some(region) = self.comments.shown().find(|c| c.id == id).map(|c| c.region) else { return };
            self.comments.active = Some(id.to_owned());
            if let Some(region) = region {
                self.reveal_region(region, pixels);
            }
            cx.notify();
            return;
        }
        let (Some(state), Some(Load::Ready(doc))) = (self.markdown.clone(), &self.document) else { return };
        let Some(comment) = self.comments.shown().find(|c| c.id == id).cloned() else { return };
        self.comments.active = Some(id.to_owned());
        self.comments.dirty = true;
        if let Some(Place::At(at)) = arrange(&[&comment], &doc.body).pop().map(|p| p.place) {
            let prefix = reader::with_header(&header(doc), "").len();
            let rendered = state.read(cx).rendered_text();
            if let Some(range) = rendered.range_for_source(prefix + at.start..prefix + at.end) {
                state.update(cx, |s, cx| s.reveal_range(range, cx)).ok();
            }
        }
        self.paint_marks(cx);
        cx.notify();
    }

    /// A Ktrlr Cloud card was clicked: the reader scrolls to its quote, which takes the stronger mark.
    pub(super) fn go_to_thread(&mut self, id: &str, cx: &mut Context<Self>) {
        let Some(thread) = self.comments.data.cloud.iter().find(|t| t.thread == id).cloned() else { return };
        self.comments.active = Some(id.to_owned());
        self.comments.dirty = true;
        if let (Some(state), Some(Load::Ready(doc))) = (self.markdown.clone(), &self.document)
            && doc.kind == Kind::Markdown
            && let Some(at) = cloud_place(&thread, &doc.body)
        {
            let prefix = reader::with_header(&header(doc), "").len();
            let rendered = state.read(cx).rendered_text();
            if let Some(range) = rendered.range_for_source(prefix + at.start..prefix + at.end) {
                state.update(cx, |s, cx| s.reveal_range(range, cx)).ok();
            }
        }
        self.paint_marks(cx);
        cx.notify();
    }

    pub(super) fn open_composer(&mut self, quote: String, lines: Option<(u32, u32)>, editing: Option<&DocComment>, window: &mut Window, cx: &mut Context<Self>) {
        if !self.can_comment() {
            return;
        }
        let (input, submit) = self.composer_input("Write a comment", window, cx);
        if let Some(comment) = editing {
            input.update(cx, |s, cx| s.set_value(comment.text.clone(), window, cx));
        }
        self.comments.pick = None;
        self.comments.page_pick = None;
        self.comments.composer =
            Some(Composer { input, quote, lines, region: None, anchor: None, editing: editing.map(|c| c.id.clone()), reply: None, float: None, error: None, saving: false, _submit: submit });
        cx.notify();
    }

    /// A focused text area where Enter types a newline and Cmd+Enter (Ctrl+Enter off macOS) saves.
    fn composer_input(&self, placeholder: &'static str, window: &mut Window, cx: &mut Context<Self>) -> (Entity<TextareaState>, Subscription) {
        let input = cx.new(|cx| TextareaState::new(window, cx).placeholder(placeholder).auto_grow(3, 10));
        let submit = cx.subscribe_in(&input, window, |this, _, event: &InputEvent, window, cx| {
            if let InputEvent::PressEnter { secondary: true, .. } = event {
                this.save_comment(window, cx);
            }
        });
        input.update(cx, |s, cx| s.focus(window, cx));
        (input, submit)
    }

    /// Reply on a Ktrlr Cloud thread's card: the card holds the editor until the reply is posted or cancelled.
    pub(super) fn open_reply(&mut self, thread: String, window: &mut Window, cx: &mut Context<Self>) {
        if self.comments.key.is_none() || !self.comments.data.cloud.iter().any(|t| t.thread == thread) {
            return;
        }
        let (input, submit) = self.composer_input("Write a reply", window, cx);
        self.comments.pick = None;
        self.comments.page_pick = None;
        self.comments.composer =
            Some(Composer { input, quote: String::new(), lines: None, region: None, anchor: None, editing: None, reply: Some(thread), float: None, error: None, saving: false, _submit: submit });
        cx.notify();
    }

    /// Posts a reply or resolves a thread through the hub, then reads the comments again: the hub has pulled the
    /// thread back onto the document's machine by the time it answers.
    fn run_cloud(&mut self, call: CloudCall, window: &mut Window, cx: &mut Context<Self>, done: impl FnOnce(&mut Self, Result<(), WriteError>, &mut Window, &mut Context<Self>) + 'static) {
        let Some((project, path)) = self.comments.key.clone() else { return };
        let asked = (project.clone(), path.clone());
        self.load(
            window,
            cx,
            move |b| match call {
                CloudCall::Reply { thread, text } => b.cloud_reply(&project, &path, &thread, &text),
                CloudCall::Resolve { thread, reopen } => b.cloud_resolve(&project, &path, &thread, reopen),
            },
            move |this, result, window, cx| {
                if result.is_ok() && this.comments.key.as_ref() == Some(&asked) {
                    this.fetch_comments(window, cx);
                }
                done(this, result, window, cx);
            },
        );
    }

    pub(super) fn resolve_thread(&mut self, thread: String, reopen: bool, window: &mut Window, cx: &mut Context<Self>) {
        if !self.comments.resolving.insert(thread.clone()) {
            return;
        }
        cx.notify();
        let key = self.comments.key.clone();
        self.run_cloud(CloudCall::Resolve { thread: thread.clone(), reopen }, window, cx, move |this, result, _, cx| {
            if this.comments.key == key {
                this.comments.resolving.remove(&thread);
            }
            if let Err(e) = result {
                this.notice(if reopen { "Couldn't reopen the thread" } else { "Couldn't resolve the thread" }, &e.message, true, cx);
            }
            cx.notify();
        });
    }

    /// The composer for a box drawn on an image, floating under the box's left corner (`at`, window coordinates).
    pub(super) fn open_region_composer(&mut self, region: Region, at: Point<Pixels>, window: &mut Window, cx: &mut Context<Self>) {
        self.open_composer(String::new(), None, None, window, cx);
        if let Some(composer) = &mut self.comments.composer {
            composer.region = Some(region);
        }
        self.float_composer(Some(at - point(px(0.0), z(PICK_GAP))), false);
    }

    pub(super) fn close_composer(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.comments.composer.take().is_some() {
            window.focus(&self.focus, cx);
            if self.document_held
                && let Some(path) = self.path.clone()
            {
                self.read(path, window, cx);
            }
            cx.notify();
        }
    }

    /// Whether a comment on this document, which the reader shows, is being typed.
    pub(super) fn typing_comment_on(&self, project: &str, path: &str) -> bool {
        self.comments.composer.is_some() && matches!(self.document, Some(Load::Ready(_))) && self.comments.key.as_ref().is_some_and(|(p, d)| p == project && d == path)
    }

    pub(super) fn save_comment(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(composer) = &mut self.comments.composer else { return };
        let field = composer.input.read(cx);
        let text = crate::tasks_view::without_newline_before(&field.value(), field.cursor()).trim().to_owned();
        if composer.saving || text.is_empty() {
            return;
        }
        composer.saving = true;
        composer.error = None;
        if let Some(thread) = composer.reply.clone() {
            self.run_cloud(CloudCall::Reply { thread, text }, window, cx, |this, result, window, cx| match result {
                Ok(()) => this.close_composer(window, cx),
                Err(e) => this.composer_failed(e, cx),
            });
            cx.notify();
            return;
        }
        let comment = match &composer.editing {
            Some(id) => NewComment { text, id: Some(id.clone()), ..NewComment::default() },
            None => NewComment { text, quote: composer.quote.clone(), lines: composer.lines, id: None, region: composer.region, anchor: composer.anchor.clone() },
        };
        self.run_comment(Call::Add(comment), window, cx, |this, result, window, cx| match result {
            Ok(_) => this.close_composer(window, cx),
            Err(e) => this.composer_failed(e, cx),
        });
        cx.notify();
    }

    /// The composer stays open with what was typed and says why.
    fn composer_failed(&mut self, e: WriteError, cx: &mut Context<Self>) {
        if let Some(composer) = &mut self.comments.composer {
            composer.saving = false;
            composer.error = Some(e.message);
        }
        cx.notify();
    }

    pub(super) fn delete_comment(&mut self, id: String, window: &mut Window, cx: &mut Context<Self>) {
        self.run_comment(Call::Remove(id), window, cx, |this, result, _, cx| {
            if let Err(e) = result {
                this.notice("Couldn't delete the comment", &e.message, true, cx);
            }
        });
    }

    /// Keys for comments, from the view's keystroke interceptor. Returns whether the key was taken.
    pub(super) fn comment_key(&mut self, keystroke: &Keystroke, window: &mut Window, cx: &mut Context<Self>) -> bool {
        let composing = self.comments.composer.as_ref().is_some_and(|c| c.input.read(cx).focus_handle(cx).is_focused(window));
        let modifiers = keystroke.modifiers;
        // In the composer Cmd+Enter saves; in the reader it sends the draft.
        if keystroke.key == "enter" && (if cfg!(target_os = "macos") { modifiers.platform && !modifiers.control } else { modifiers.control }) && !modifiers.shift && !modifiers.alt {
            if composing || !self.can_comment() || self.comments.data.draft.is_empty() || self.dialog.is_some() || !self.reader_has_keys(window, cx) {
                return false;
            }
            self.open_send_comments(window, cx);
            return true;
        }
        if modifiers.modified() {
            return false;
        }
        match keystroke.key.as_str() {
            "escape" if composing => self.close_composer(window, cx),
            "c" if !composing && self.can_comment() && self.dialog.is_none() && self.reader_has_keys(window, cx) => self.open_composer_here(window, cx),
            _ => return false,
        }
        true
    }

    /// The reader has the keyboard when the view does and no field in it (the picker, the search) holds it.
    fn reader_has_keys(&self, window: &Window, cx: &App) -> bool {
        self.focus.contains_focused(window, cx) && !self.picker.read(cx).has_focus(window, cx) && !self.search.input.read(cx).focus_handle(cx).is_focused(window)
    }

    /// The document a comment command means: the open Markdown document of `project`, which `path` may name.
    fn commentable(&self, command: &str, project: &str, path: Option<&str>) -> Result<(String, String), String> {
        let Some((shown_project, shown_path)) = self.comments.key.clone().filter(|_| self.can_comment()) else {
            return Err(format!("{command} needs a Markdown document open in the pane"));
        };
        if project != shown_project {
            return Err(format!("the pane shows {shown_project}, not {project}"));
        }
        if path.is_some_and(|p| p != shown_path) {
            return Err(format!("{command} comments on the open document, {shown_path}: open the other one first"));
        }
        Ok((shown_project, shown_path))
    }

    /// `drive.comment`: an agent's call comments on `quote`, else on the reader's selection, else on the whole
    /// document. A person's call with no `text` opens the composer.
    pub fn comment_command(
        &mut self,
        project: String,
        path: Option<String>,
        text: Option<String>,
        quote: Option<String>,
        person: bool,
        done: Reply,
        toast: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let (shown_project, shown_path) = match self.commentable("drive.comment", &project, path.as_deref()) {
            Ok(shown) => shown,
            Err(e) => return done(Err(e)),
        };
        let quote = quote.filter(|q| !q.is_empty());
        let selection = if quote.is_none() { self.selection(cx) } else { None };
        let Some(text) = text.filter(|t| !t.trim().is_empty()) else {
            if !person {
                return done(Err("drive.comment needs text: the comment".to_owned()));
            }
            self.open_composer(quote.or(selection.as_ref().map(|q| q.quote.clone())).unwrap_or_default(), selection.map(|q| q.lines), None, window, cx);
            return done(Ok(json!({ "asked": "text" })));
        };
        let comment = match (quote, selection) {
            (Some(quote), _) => NewComment { text, quote, ..NewComment::default() },
            (None, Some(selected)) => NewComment { text, quote: selected.quote, lines: Some(selected.lines), ..NewComment::default() },
            (None, None) => NewComment { text, ..NewComment::default() },
        };
        self.run_comment(Call::Add(comment), window, cx, move |this, result, _, cx| match result {
            Ok(data) => {
                let drafts: Vec<Value> = data.draft.iter().map(|c| json!({ "id": c.id, "text": c.text, "quote": c.quote })).collect();
                done(Ok(json!({ "project": shown_project, "path": shown_path, "comments": drafts })));
            }
            Err(e) => {
                if toast {
                    this.notice("Couldn't comment", &e.message, true, cx);
                }
                done(Err(e.message));
            }
        });
    }

    /// Opens the Send dialog for the draft: every machine's agents, since the text carries its quotes.
    pub(super) fn open_send_comments(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let (Some((project, path)), None) = (self.comments.key.clone(), &self.dialog) else { return };
        let count = self.comments.data.draft.len();
        if count == 0 || !self.can_comment() {
            return;
        }
        let (items, many) = self.agent_items();
        let choices = actions::agent_choices(&items, many, None, &self.suggest(&project));
        let name = path.rsplit('/').next().unwrap_or(&path).to_owned();
        let entity = cx.new(|cx| SendToAgentDialog::for_comments(&name, count, choices, window, cx));
        let events = cx.subscribe_in(&entity, window, |this, _, event: &DialogEvent, window, cx| this.dialog_answered(event, window, cx));
        self.show_dialog(project, DialogOp::SendComments { path }, DialogEntity::Send(entity), events, cx);
    }

    /// Types the draft into `session`'s agent. The comments are read again on success: the draft is sent now.
    pub(super) fn send_comments_to(
        &mut self,
        project: String,
        path: String,
        session: String,
        note: Option<String>,
        window: &mut Window,
        cx: &mut Context<Self>,
        after: impl FnOnce(&mut Self, Result<(SentComments, String), SendCommentsError>, &mut Window, &mut Context<Self>) + 'static,
    ) {
        let (items, _) = self.agent_items();
        let label = items.get(&session).and_then(|i| i["name"].as_str()).filter(|n| !n.is_empty()).unwrap_or(&session).to_owned();
        self.load(
            window,
            cx,
            move |b| b.send_comments(&project, &path, &session, note.as_deref()).map(|sent| (sent, label)),
            move |this, result, window, cx| {
                if result.is_ok() {
                    this.fetch_comments(window, cx);
                }
                after(this, result, window, cx);
            },
        );
    }

    /// One toast for the answer. A failure that carries the text offers to copy it.
    pub(super) fn send_comments_toast(&mut self, result: Result<(SentComments, String), SendCommentsError>, cx: &mut Context<Self>) {
        match result {
            Ok((sent, label)) => self.notice(&format!("Sent {} to {label}", crate::confirm::count(sent.sent as usize, "comment")), "", false, cx),
            Err(SendCommentsError { message, text: None }) => self.notice("Couldn't send the comments", &message, true, cx),
            Err(SendCommentsError { message, text: Some(text) }) => {
                let actions = json!([{ "label": "Copy comments", "name": "app.copy", "args": { "text": text } }, { "label": "Dismiss" }]);
                cx.emit(DriveEvent::Toast(json!({ "title": "Couldn't send the comments", "body": message, "level": "error", "sticky": true, "actions": actions })));
            }
        }
    }

    /// `drive.send_comments`: with a session an agent's call sends at once; a person's call without one gets the dialog.
    pub fn send_comments_command(
        &mut self,
        project: String,
        path: Option<String>,
        session: Option<String>,
        note: Option<String>,
        person: bool,
        done: Reply,
        toast: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let (project, path) = match self.commentable("drive.send_comments", &project, path.as_deref()) {
            Ok(shown) => shown,
            Err(e) => return done(Err(e)),
        };
        if self.comments.data.draft.is_empty() {
            return done(Err("drive.send_comments needs comments: the draft has none".to_owned()));
        }
        let Some(session) = session.filter(|s| !s.is_empty()) else {
            if !person {
                return done(Err("drive.send_comments needs session: the agent to send to".to_owned()));
            }
            self.open_send_comments(window, cx);
            return done(Ok(json!({ "asked": "session" })));
        };
        let reply = json!({ "project": project, "path": path, "session": session });
        self.send_comments_to(project, path, session, note.filter(|n| !n.trim().is_empty()), window, cx, move |this, result, _, cx| match result {
            Ok((sent, label)) => {
                let mut reply = reply;
                reply["sent"] = json!(sent.sent);
                reply["session"] = json!(sent.session);
                if toast {
                    this.send_comments_toast(Ok((sent, label)), cx);
                }
                done(Ok(reply));
            }
            Err(e) => {
                let message = e.message.clone();
                if toast {
                    this.send_comments_toast(Err(e), cx);
                }
                done(Err(message));
            }
        });
    }

    /// `drive.discard_comments` on the open document: its draft goes, kept by the daemon as dismissed. The window asks
    /// a person first.
    pub fn discard_comments_command(&mut self, project: String, path: Option<String>, done: Reply, toast: bool, window: &mut Window, cx: &mut Context<Self>) {
        let (project, path) = match self.commentable("drive.discard_comments", &project, path.as_deref()) {
            Ok(shown) => shown,
            Err(e) => return done(Err(e)),
        };
        let discarded = self.comments.data.draft.len();
        if discarded == 0 {
            return done(Err("drive.discard_comments needs comments: the draft has none".to_owned()));
        }
        self.run_comment(Call::Discard, window, cx, move |this, result, _, cx| match result {
            Ok(_) => done(Ok(json!({ "project": project, "path": path, "discarded": discarded }))),
            Err(e) => {
                if toast {
                    this.notice("Couldn't clear the draft", &e.message, true, cx);
                }
                done(Err(e.message));
            }
        });
    }

    /// How many comments the open document's draft has.
    pub fn draft_len(&self) -> usize {
        self.comments.data.draft.len()
    }

    /// The Clear link: the window confirms, then runs `drive.discard_comments`.
    fn ask_discard(&mut self, cx: &mut Context<Self>) {
        let Some((project, path)) = self.comments.key.clone() else { return };
        cx.emit(DriveEvent::Run { name: "drive.discard_comments", args: json!({ "project": project, "path": path }) });
    }

    pub(super) fn toggle_history(&mut self, cx: &mut Context<Self>) {
        self.comments.history = !self.comments.history;
        self.comments.dirty = true;
        self.paint_marks(cx);
        cx.notify();
    }

    /// Send for the reader's top bar, drawn as the diff view's: an accent pill with the draft's count. It keeps its
    /// place for any document and fades, with the reason as a tooltip, when there is nothing to send.
    pub(super) fn render_comment_controls(&self, doc: &super::Document, cx: &mut Context<Self>) -> AnyElement {
        let commentable = matches!(doc.kind, Kind::Markdown | Kind::Image) || self.shows_page();
        let drafts = self.comments.data.draft.len();
        let can_send = commentable && drafts > 0;
        let keys = if cfg!(target_os = "macos") { "Cmd+Enter" } else { "Ctrl+Enter" };
        let tip: SharedString = if !commentable {
            NOT_COMMENTABLE.into()
        } else if drafts == 0 && doc.kind == Kind::Image {
            "Nothing to send: drag a box on the image to comment on it".into()
        } else if drafts == 0 {
            "Nothing to send: select text to comment on it".into()
        } else {
            format!("Send {} to an agent, with an optional note ({keys})", crate::confirm::count(drafts, "comment")).into()
        };
        let accent = c("accent");
        let tint = |a: f32| Hsla { a, ..accent };
        let send = div()
            .id("drive-send-comments")
            .debug_selector(|| "drive-send-comments".into())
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
            .child(drafts.to_string())
            .when(can_send, |d| d.cursor_pointer().hover(move |s| s.bg(tint(0.24))).on_click(cx.listener(|this, _, window, cx| this.open_send_comments(window, cx))))
            .when(!can_send, |d| d.opacity(tokens::fade::DISABLED).cursor_default())
            .tooltip(move |_, cx| cx.new(|_| ui::Tip(tip.clone())).into());
        let pick = (commentable && self.shows_page()).then(|| self.render_pick_mode_button(cx));
        div().flex().flex_none().items_center().gap(z(6.0)).children(pick).child(self.render_history_button(commentable, cx)).child(send).into_any_element()
    }

    /// Pick mode on a page: on, the page outlines the element under the pointer and a click comments on it.
    fn render_pick_mode_button(&self, cx: &mut Context<Self>) -> AnyElement {
        let on = self.comments.picking;
        let color = if on { c("foreground") } else { c("dim") };
        div()
            .id("drive-pick-element")
            .debug_selector(|| "drive-pick-element".into())
            .flex()
            .flex_none()
            .items_center()
            .justify_center()
            .size(z(28.0))
            .rounded(z(tokens::radius::CONTROL))
            .when(on, |d| d.bg(c("hover")))
            .child(ui::icon(Icon::Crosshair, 14.0, color))
            .cursor_pointer()
            .hover(|s| s.bg(c("hover")))
            .on_click(cx.listener(|this, _, _, cx| this.toggle_pick_mode(cx)))
            .tooltip(|_, cx| cx.new(|_| ui::Tip("Comment on an element".into())).into())
            .into_any_element()
    }

    /// Sent reviews leave the reader; this shows them again, read-only. It keeps its place and fades when the document
    /// has none.
    fn render_history_button(&self, commentable: bool, cx: &mut Context<Self>) -> AnyElement {
        let reviews = self.comments.data.sent_reviews;
        let on = self.comments.history;
        let can = commentable && reviews > 0;
        let tip: SharedString = if !commentable {
            NOT_COMMENTABLE.into()
        } else if reviews == 0 {
            "No sent reviews: a review leaves the reader once it is sent".into()
        } else if on {
            "Hide sent reviews".into()
        } else {
            format!("Show sent reviews ({reviews})").into()
        };
        let color = if on { c("foreground") } else { c("dim") };
        div()
            .id("drive-sent-reviews")
            .debug_selector(|| "drive-sent-reviews".into())
            .flex()
            .flex_none()
            .items_center()
            .justify_center()
            .size(z(28.0))
            .rounded(z(tokens::radius::CONTROL))
            .when(on, |d| d.bg(c("hover")))
            .child(ui::icon(Icon::Clock, 14.0, color))
            .when(can, |d| d.cursor_pointer().hover(|s| s.bg(c("hover"))).on_click(cx.listener(|this, _, _, cx| this.toggle_history(cx))))
            .when(!can, |d| d.opacity(tokens::fade::DISABLED).cursor_default())
            .tooltip(move |_, cx| cx.new(|_| ui::Tip(tip.clone())).into())
            .into_any_element()
    }

    /// The Comment button at the end of the reader's selection, while the selection is in view.
    pub(super) fn render_pick(&self, cx: &mut Context<Self>) -> Option<AnyElement> {
        if self.comments.composer.is_some() {
            return None;
        }
        let (at, above) = self.page_pick_point().or_else(|| Some((self.pick_point(cx)?, self.comments.pick.as_ref().is_some_and(|pick| pick.above))))?;
        let float = ui::selection_button::Float { id: "drive-comment-pick", icon: Icon::Chat, label: "Comment", tip: "Comment on the selected text (c)" };
        Some(ui::selection_button::button(float, at, above, cx.listener(|this, _, window, cx| this.comment_on_pick(window, cx))))
    }

    /// A new comment's composer, floating by the selection as Hive's does: the line and the quote in a header that
    /// drags it, the text area, then Cancel and Add comment.
    pub(super) fn render_floating_composer(&self, cx: &mut Context<Self>) -> Option<AnyElement> {
        let composer = self.comments.composer.as_ref()?;
        let float = composer.float?;
        composer.input.update(cx, |s, _| s.set_editor_style(ui::input_style()));
        let lines = composer.lines.map(|(start, end)| if start == end { format!("L{start}") } else { format!("L{start}-{end}") }).or_else(|| composer.region.map(size_label));
        let excerpt = match composer.region {
            Some(r) => format!("Region at {}, {}", r.x, r.y),
            None => format!("\u{201c}{}\u{201d}", first_line(&composer.quote)),
        };
        let header = div()
            .id("drive-composer-grip")
            .debug_selector(|| "drive-composer-grip".into())
            .flex()
            .items_center()
            .gap(z(8.0))
            .min_w_0()
            .cursor(if float.held.is_some() { CursorStyle::ClosedHand } else { CursorStyle::OpenHand })
            .when_some(lines, |d, lines| d.child(div().flex_none().font_family(crate::ui::mono()).text_size(z(tokens::text::CAPTION)).text_color(c("dim")).child(lines)))
            .child(div().flex_1().min_w_0().truncate().text_size(z(tokens::text::BODY)).text_color(c("muted")).child(excerpt))
            .child(div().flex_none().font_family(crate::ui::mono()).text_size(z(tokens::text::CAPTION)).text_color(c("dim")).child("Esc"))
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(|this, event: &MouseDownEvent, _, cx| {
                    cx.stop_propagation();
                    if let Some(float) = this.comments.composer.as_mut().and_then(|c| c.float.as_mut()) {
                        float.held = Some(event.position - float.offset);
                        cx.notify();
                    }
                }),
            )
            .tooltip(|_, cx| cx.new(|_| ui::Tip("Drag to move".into())).into());
        let panel = div()
            .id("drive-composer")
            .debug_selector(|| "drive-composer".into())
            .occlude()
            .flex()
            .flex_col()
            .gap(z(10.0))
            .w(z(FLOAT_WIDTH))
            .p(z(12.0))
            .rounded(z(tokens::radius::XL))
            .border_1()
            .border_color(c("border"))
            .bg(c("popover"))
            .shadow(vec![BoxShadow { color: c("shadow"), offset: point(px(0.0), px(16.0)), blur_radius: px(34.0), spread_radius: px(-12.0), inset: false }])
            .child(header)
            .child(if composer.reply.is_some() { self.render_editor(composer, "Reply", "reply", cx) } else { self.render_editor(composer, "Add comment", "save", cx) })
            .when(float.held.is_some(), |d| d.child(Self::float_drag_listener(cx)));
        let gap = point(px(0.0), z(PICK_GAP));
        let placed = if float.above { anchored().anchor(Anchor::BottomLeft).position(float.at + float.offset - gap) } else { anchored().position(float.at + float.offset + gap) };
        Some(deferred(placed.snap_to_window().child(panel)).with_priority(2).into_any_element())
    }

    /// Follows the pointer from the window's capture phase while the composer's header is held, so the pointer can
    /// leave the composer.
    fn float_drag_listener(cx: &mut Context<Self>) -> AnyElement {
        let view = cx.entity().downgrade();
        canvas(
            |_, _, _| {},
            move |_, _, window, _| {
                let v = view.clone();
                window.on_mouse_event(move |ev: &MouseMoveEvent, phase, _, cx| {
                    if phase != DispatchPhase::Capture {
                        return;
                    }
                    let _ = v.update(cx, |this, cx| {
                        let Some(float) = this.comments.composer.as_mut().and_then(|c| c.float.as_mut()) else { return };
                        let Some(held) = float.held else { return };
                        if ev.pressed_button == Some(MouseButton::Left) {
                            float.offset = ev.position - held;
                        } else {
                            float.held = None;
                        }
                        cx.notify();
                    });
                });
                let v = view.clone();
                window.on_mouse_event(move |ev: &MouseUpEvent, phase, _, cx| {
                    if phase == DispatchPhase::Capture && ev.button == MouseButton::Left {
                        let _ = v.update(cx, |this, cx| {
                            if let Some(float) = this.comments.composer.as_mut().and_then(|c| c.float.as_mut()) {
                                float.held = None;
                                cx.notify();
                            }
                        });
                    }
                });
            },
        )
        .absolute()
        .size_0()
        .into_any_element()
    }

    pub(super) fn comments_visible(&self) -> bool {
        self.comments.visible()
    }

    /// The column at the reader's right edge: a card per draft comment in document order, then the outdated ones
    /// under their own label; with the history on, the sent comments the same way under "Sent reviews". Clear and
    /// the history switch sit at its foot.
    pub(super) fn render_comments_column(&self, body: &str, cx: &mut Context<Self>) -> AnyElement {
        if let Some(composer) = &self.comments.composer {
            composer.input.update(cx, |s, _| s.set_editor_style(ui::input_style()));
        }
        let mut cards: Vec<AnyElement> = Vec::new();
        let draft: Vec<&DocComment> = self.comments.data.draft.iter().collect();
        self.push_cards(&mut cards, &draft, 0, "drive-comments-outdated", body, cx);
        if !self.comments.data.cloud.is_empty() {
            cards.push(div().debug_selector(|| "drive-comments-cloud".into()).pt(z(6.0)).px(z(2.0)).child(ui::section_label("Ktrlr Cloud")).into_any_element());
            cards.extend(self.comments.data.cloud.iter().enumerate().map(|(ix, thread)| self.render_cloud_thread(ix, thread, cx)));
        }
        if self.comments.history && !self.comments.data.sent.is_empty() {
            cards.push(div().debug_selector(|| "drive-comments-sent".into()).pt(z(6.0)).px(z(2.0)).child(ui::section_label("Sent reviews")).into_any_element());
            let sent: Vec<&DocComment> = self.comments.data.sent.iter().collect();
            self.push_cards(&mut cards, &sent, draft.len(), "drive-comments-sent-outdated", body, cx);
        }
        self.comments
            .width
            .panel("drive-comments-edge", |v: &mut Self| &mut v.comments.width, cx)
            .debug_selector(|| "drive-comments".into())
            .flex()
            .flex_col()
            .child(div().id("drive-comments-list").flex().flex_col().flex_1().min_h_0().gap(z(8.0)).px(z(12.0)).py(z(10.0)).overflow_y_scroll().track_scroll(&self.comments.scroll).children(cards))
            .child(self.render_column_foot(cx))
            .into_any_element()
    }

    /// One group of cards, numbered from 1; `first` keeps their element ids apart from an earlier group's.
    fn push_cards(&self, cards: &mut Vec<AnyElement>, comments: &[&DocComment], first: usize, outdated_id: &'static str, body: &str, cx: &mut Context<Self>) {
        let mut outdated_label = false;
        let placed = if self.shows_page() { arrange_page(comments, &self.comments.page) } else { arrange(comments, body) };
        for (n, p) in placed.iter().enumerate() {
            if p.place == Place::Outdated && !outdated_label {
                outdated_label = true;
                cards.push(div().debug_selector(move || outdated_id.into()).pt(z(6.0)).px(z(2.0)).child(ui::section_label("Outdated")).into_any_element());
            }
            cards.push(self.render_comment(first + n, n + 1, p, body, cx));
        }
    }

    /// Clear on the left, which discards the draft after the window's confirm, and the sent reviews switch on the
    /// right. Both keep their place: Clear fades with no draft, the switch with no sent review.
    fn render_column_foot(&self, cx: &mut Context<Self>) -> AnyElement {
        let drafts = self.comments.data.draft.len();
        let reviews = self.comments.data.sent_reviews;
        let clear_tip: SharedString = if drafts == 0 { "Nothing to clear: the draft is empty".into() } else { format!("Discard the draft's {}", crate::confirm::count(drafts, "comment")).into() };
        let clear = div()
            .id("drive-comments-clear")
            .debug_selector(|| "drive-comments-clear".into())
            .px(z(6.0))
            .py(z(2.0))
            .mx(z(-6.0))
            .rounded(z(tokens::radius::SM))
            .text_size(z(tokens::text::DETAIL))
            .text_color(c("muted"))
            .child("Clear draft")
            .when(drafts > 0, |d| d.cursor_pointer().hover(|s| s.bg(c("hover")).text_color(ui::danger())).on_click(cx.listener(|this, _, _, cx| this.ask_discard(cx))))
            .when(drafts == 0, |d| d.opacity(tokens::fade::DISABLED))
            .tooltip(move |_, cx| cx.new(|_| ui::Tip(clear_tip.clone())).into());
        let label: SharedString = format!("Sent reviews ({reviews})").into();
        let this = cx.weak_entity();
        let history = ui::Switch::new("drive-comments-history", self.comments.history).disabled(reviews == 0).label(label.clone()).on_change(move |_, _, cx| {
            this.update(cx, |this, cx| this.toggle_history(cx)).ok();
        });
        div()
            .debug_selector(|| "drive-comments-foot".into())
            .flex()
            .flex_none()
            .items_center()
            .justify_between()
            .h(z(tokens::size::LIST_ROW))
            .px(z(12.0))
            .border_t_1()
            .border_color(c("border"))
            .child(clear)
            .child(
                div()
                    .debug_selector(|| "drive-comments-history".into())
                    .flex()
                    .items_center()
                    .gap(z(8.0))
                    .text_size(z(tokens::text::DETAIL))
                    .text_color(c("muted"))
                    .child(div().when(reviews == 0, |d| d.opacity(tokens::fade::DISABLED)).child(label))
                    .child(history),
            )
            .into_any_element()
    }

    /// The comment's text area with its error, then Cancel and `save`: in the floating composer, or in place of an
    /// edited comment's text.
    fn render_editor(&self, composer: &Composer, save: &'static str, verb: &'static str, cx: &mut Context<Self>) -> Div {
        let keys = if cfg!(target_os = "macos") { "Cmd+Enter" } else { "Ctrl+Enter" };
        let link = |id: &'static str, label: &'static str| {
            div().id(id).debug_selector(move || id.into()).px(z(6.0)).py(z(2.0)).rounded(z(tokens::radius::SM)).text_size(z(tokens::text::DETAIL)).cursor_pointer().child(label)
        };
        let actions = div()
            .flex()
            .items_center()
            .gap(z(4.0))
            .child(div().font_family(crate::ui::mono()).text_size(z(tokens::text::CAPTION)).text_color(c("dim")).child(keys))
            .child(div().flex_1())
            .child(
                link("drive-comment-cancel", "Cancel")
                    .text_color(c("muted"))
                    .hover(|s| s.bg(c("hover")).text_color(c("foreground")))
                    .on_click(cx.listener(|this, _, window, cx| this.close_composer(window, cx))),
            )
            .child(
                link("drive-comment-save", save)
                    .text_color(c("focus"))
                    .font_weight(FontWeight::MEDIUM)
                    .hover(|s| s.bg(c("hover")))
                    .when(composer.saving, |d| d.opacity(tokens::fade::INACTIVE))
                    .on_click(cx.listener(|this, _, window, cx| this.save_comment(window, cx))),
            );
        div()
            .flex()
            .flex_col()
            .gap(z(8.0))
            .child(ui::text_area(&composer.input, format!("{keys} to {verb}, Esc to cancel")))
            .when_some(composer.error.clone(), |d, error| d.child(div().text_size(z(tokens::text::DETAIL)).text_color(ui::danger()).child(error)))
            .child(actions)
    }

    /// A comment's card, as Hive's: the badge, You and the lines it covers, a one-line excerpt of its quote, the text,
    /// then Edit and Delete. A click on it scrolls the reader to its text.
    fn render_comment(&self, ix: usize, number: usize, placed: &Placed, body: &str, cx: &mut Context<Self>) -> AnyElement {
        let comment = placed.comment;
        let editor = self.comments.composer.as_ref().filter(|c| c.editing.as_deref() == Some(comment.id.as_str()));
        let active = self.comments.active.as_deref() == Some(comment.id.as_str());
        let (edit, delete, go) = (comment.clone(), comment.id.clone(), comment.id.clone());
        let accent = c("accent");
        let badge = div()
            .flex()
            .flex_none()
            .items_center()
            .justify_center()
            .size(z(18.0))
            .rounded_full()
            .bg(accent)
            .font_family(crate::ui::mono())
            .text_size(z(tokens::text::CAPTION))
            .font_weight(FontWeight::SEMIBOLD)
            .text_color(ui::button::ink_on(accent))
            .child(number.to_string());
        let lines = comment.lines.or_else(|| match &placed.place {
            Place::At(at) => Some(body_lines(body, at.clone())),
            _ => None,
        });
        let lines = lines.map(|(start, end)| if start == end { format!("L{start}") } else { format!("L{start}-{end}") }).or_else(|| comment.region.map(size_label));
        let head = div()
            .flex()
            .items_center()
            .gap(z(8.0))
            .min_w_0()
            .child(badge)
            .child(div().text_size(z(tokens::text::BODY)).font_weight(FontWeight::SEMIBOLD).text_color(c("foreground")).child("You"))
            .when(comment.sent, |d| d.child(ui::chip("Sent", None, Tone::Neutral)))
            .child(div().flex_1())
            .when_some(lines, |d, lines| d.child(div().flex_none().font_family(crate::ui::mono()).text_size(z(tokens::text::CAPTION)).text_color(c("dim")).child(lines)));
        let link = |id: (&'static str, usize), label: &'static str| {
            div().id(id).px(z(4.0)).mx(z(-4.0)).rounded(z(tokens::radius::SM)).text_size(z(tokens::text::DETAIL)).text_color(c("muted")).cursor_pointer().child(label)
        };
        let card = div()
            .id(("drive-comment", ix))
            .debug_selector(move || format!("drive-comment-{ix}"))
            .flex()
            .flex_col()
            .flex_none()
            .gap(z(8.0))
            .px(z(14.0))
            .py(z(12.0))
            .rounded(z(tokens::radius::LG))
            .border_1()
            .border_color(if active { Hsla { a: 0.45, ..accent } } else { c("border") })
            .bg(c("surface"))
            .cursor_pointer()
            .hover(|s| s.bg(c("hover")))
            .when(comment.sent, |d| d.opacity(tokens::fade::INACTIVE))
            .on_click(cx.listener(move |this, _, _, cx| this.go_to_comment(&go, cx)))
            .child(head)
            .when(!comment.quote.is_empty(), |d| {
                d.child(
                    div().debug_selector(move || format!("drive-comment-quote-{ix}")).truncate().text_size(z(tokens::text::DETAIL)).text_color(c("dim")).child(first_line(&comment.quote).to_owned()),
                )
            });
        if let Some(composer) = editor {
            return card.child(self.render_editor(composer, "Save", "save", cx).debug_selector(move || format!("drive-comment-editor-{ix}"))).into_any_element();
        }
        card.child(div().text_size(z(tokens::text::BODY)).text_color(c("foreground")).child(comment.text.clone()))
            .when(!comment.sent, |d| {
                d.child(
                    div()
                        .flex()
                        .items_center()
                        .child(link(("drive-comment-edit", ix), "Edit").debug_selector(move || format!("drive-comment-edit-{ix}")).hover(|s| s.bg(c("hover")).text_color(c("foreground"))).on_click(
                            cx.listener(move |this, _, window, cx| {
                                cx.stop_propagation();
                                this.open_composer(edit.quote.clone(), None, Some(&edit), window, cx)
                            }),
                        ))
                        .child(div().flex_1())
                        .child(link(("drive-comment-delete", ix), "Delete").hover(|s| s.text_color(ui::danger())).on_click(cx.listener(move |this, _, window, cx| {
                            cx.stop_propagation();
                            this.delete_comment(delete.clone(), window, cx)
                        }))),
                )
            })
            .into_any_element()
    }
}

impl DriveView {
    /// A Ktrlr Cloud thread's card: who opened it and the badge of an agent that did, the lines, a one-line excerpt of
    /// its quote, then each comment with its author, and Reply and Resolve (Reopen once resolved). A click scrolls the
    /// reader to its quote. The server keeps the thread, so both actions go through the hub. A resolved thread stays in
    /// place, faded.
    fn render_cloud_thread(&self, ix: usize, thread: &CloudThread, cx: &mut Context<Self>) -> AnyElement {
        let author = |post: &CloudPost, size: f32| {
            let name = if post.deleted { "Deleted comment".to_owned() } else { post.author.clone() };
            div()
                .flex()
                .items_center()
                .gap(z(6.0))
                .min_w_0()
                .child(div().truncate().text_size(z(size)).font_weight(FontWeight::SEMIBOLD).text_color(c("foreground")).child(name))
                .when_some(post.agent.clone(), |d, agent| d.child(ui::chip(agent, None, Tone::Neutral)))
        };
        let lines = thread.lines.map(|(start, end)| if start == end { format!("L{start}") } else { format!("L{start}-{end}") });
        let first = thread.comments.first();
        let head = div()
            .flex()
            .items_center()
            .gap(z(8.0))
            .min_w_0()
            .when_some(first, |d, post| d.child(author(post, tokens::text::BODY)))
            .when(thread.outdated, |d| d.child(ui::chip("Outdated", None, Tone::Neutral)))
            .when(thread.resolved_by.is_some(), |d| d.child(ui::chip("Resolved", None, Tone::Neutral)))
            .child(div().flex_1())
            .when_some(lines, |d, lines| d.child(div().flex_none().font_family(crate::ui::mono()).text_size(z(tokens::text::CAPTION)).text_color(c("dim")).child(lines)));
        let replies = thread.comments.iter().skip(1).map(|post| {
            div()
                .flex()
                .flex_col()
                .gap(z(2.0))
                .pl(z(10.0))
                .border_l_1()
                .border_color(c("border"))
                .child(author(post, tokens::text::DETAIL))
                .child(div().text_size(z(tokens::text::BODY)).text_color(c("foreground")).child(post.text.clone()))
        });
        let resolved = thread.resolved_by.is_some();
        let tip: Option<SharedString> = thread.resolved_by.as_ref().map(|who| format!("Resolved by {who}").into());
        let active = self.comments.active.as_deref() == Some(thread.thread.as_str());
        let editor = self.comments.composer.as_ref().filter(|c| c.float.is_none() && c.reply.as_deref() == Some(thread.thread.as_str()));
        let accent = c("accent");
        let (go, reply, resolve) = (thread.thread.clone(), thread.thread.clone(), thread.thread.clone());
        let card = div()
            .id(("drive-cloud-thread", ix))
            .debug_selector(move || format!("drive-cloud-thread-{ix}"))
            .flex()
            .flex_col()
            .flex_none()
            .gap(z(8.0))
            .px(z(14.0))
            .py(z(12.0))
            .rounded(z(tokens::radius::LG))
            .border_1()
            .border_color(if active { Hsla { a: 0.45, ..accent } } else { c("border") })
            .bg(c("surface"))
            .cursor_pointer()
            .hover(|s| s.bg(c("hover")))
            .on_click(cx.listener(move |this, _, _, cx| this.go_to_thread(&go, cx)))
            .child(
                // A resolved thread fades its words, not its buttons: Reopen must read as something to click.
                div()
                    .id(("drive-cloud-thread-body", ix))
                    .flex()
                    .flex_col()
                    .gap(z(8.0))
                    .when(resolved, |d| d.opacity(tokens::fade::INACTIVE))
                    .child(head)
                    .when(!thread.quote.is_empty(), |d| d.child(div().truncate().text_size(z(tokens::text::DETAIL)).text_color(c("dim")).child(first_line(&thread.quote).to_owned())))
                    .when_some(first.filter(|p| !p.deleted), |d, post| d.child(div().text_size(z(tokens::text::BODY)).text_color(c("foreground")).child(post.text.clone())))
                    .children(replies)
                    .when_some(tip, |d, tip| d.tooltip(move |_, cx| cx.new(|_| ui::Tip(tip.clone())).into())),
            );
        if let Some(composer) = editor {
            return card.child(self.render_editor(composer, "Reply", "reply", cx).debug_selector(move || format!("drive-cloud-reply-editor-{ix}"))).into_any_element();
        }
        let link = |id: (&'static str, usize), label: &'static str| {
            div()
                .id(id)
                .px(z(4.0))
                .mx(z(-4.0))
                .rounded(z(tokens::radius::SM))
                .text_size(z(tokens::text::DETAIL))
                .text_color(c("muted"))
                .cursor_pointer()
                .hover(|s| s.bg(c("hover")).text_color(c("foreground")))
                .child(label)
        };
        let busy = self.comments.resolving.contains(&thread.thread);
        card.child(
            div()
                .flex()
                .items_center()
                .child(link(("drive-cloud-reply", ix), "Reply").debug_selector(move || format!("drive-cloud-reply-{ix}")).on_click(cx.listener(move |this, _, window, cx| {
                    cx.stop_propagation();
                    this.open_reply(reply.clone(), window, cx)
                })))
                .child(div().flex_1())
                .child(
                    link(("drive-cloud-resolve", ix), if resolved { "Reopen" } else { "Resolve" })
                        .debug_selector(move || format!("drive-cloud-resolve-{ix}"))
                        .when(busy, |d| d.opacity(tokens::fade::INACTIVE))
                        .on_click(cx.listener(move |this, _, window, cx| {
                            cx.stop_propagation();
                            this.resolve_thread(resolve.clone(), resolved, window, cx)
                        })),
                ),
        )
        .into_any_element()
    }
}

/// A region's size, as a card and the composer label it: `120×80`.
fn size_label(region: Region) -> String {
    format!("{}\u{d7}{}", region.w, region.h)
}

/// The first line of `text`, for a one-line excerpt.
fn first_line(text: &str) -> &str {
    text.lines().find(|l| !l.trim().is_empty()).unwrap_or("").trim()
}

/// The 1-based body lines `at` covers.
fn body_lines(body: &str, at: Range<usize>) -> (u32, u32) {
    let line = |to: usize| body[..to.min(body.len())].matches('\n').count() as u32 + 1;
    (line(at.start), line(at.end.saturating_sub(1).max(at.start)))
}

#[cfg(test)]
mod tests {
    use super::{DocComment, Place, arrange, quoted};

    fn comment(id: &str, quote: &str) -> DocComment {
        DocComment { id: id.into(), text: format!("on {id}"), quote: quote.into(), sent: false, lines: None, region: None, anchor: None }
    }

    #[test]
    fn a_selection_becomes_a_quote_with_the_body_lines_of_its_first_and_last_character() {
        let body = "# Plan\n\nAlpha beta\ngamma delta\n\nomega\n";
        let at = |needle: &str| body.find(needle).unwrap();
        let (start, end) = (at("beta"), at("delta") + "delta".len());
        let q = quoted(body, start..end, 0).unwrap();
        assert_eq!((q.quote.as_str(), q.lines), ("beta\ngamma delta", (3, 4)));
        let q = quoted(body, at("omega")..body.len(), 0).unwrap();
        assert_eq!((q.quote.as_str(), q.lines), ("omega", (6, 6)), "the newline after the text is not the quote");
        let q = quoted(body, at("gamma")..at("omega"), 0).unwrap();
        assert_eq!((q.quote.as_str(), q.lines), ("gamma delta", (4, 4)), "blank lines around it do not stretch it");
    }

    #[test]
    fn the_header_block_before_the_body_is_not_part_of_a_selection() {
        let body = "one two\n";
        let prefix = 40;
        assert_eq!(quoted(body, 0..prefix + 3, prefix).map(|q| q.quote), Some("one".to_owned()), "a selection from the top starts at the body");
        assert_eq!(quoted(body, 0..prefix, prefix), None);
        assert_eq!(quoted(body, prefix + 3..prefix + 4, prefix), None, "white space alone is no quote");
        assert_eq!(quoted("åäö", prefix..prefix + 4, prefix).map(|q| q.quote), Some("åä".to_owned()));
    }

    #[test]
    fn comments_list_whole_document_first_then_by_position_then_outdated() {
        let body = "alpha\n\nbeta\n\ngamma\n";
        let (a, b, g, gone, whole, twice) = (comment("a", "alpha"), comment("b", "beta"), comment("g", "gamma"), comment("x", "deleted text"), comment("w", ""), comment("t", "beta"));
        let order: Vec<(&str, Place)> = arrange(&[&g, &gone, &b, &whole, &a, &twice], body).into_iter().map(|p| (p.comment.id.as_str(), p.place)).collect();
        let ids: Vec<&str> = order.iter().map(|(id, _)| *id).collect();
        assert_eq!(ids, ["w", "a", "b", "t", "g", "x"], "equal places keep the order given");
        assert_eq!(order[1].1, Place::At(0..5));
        assert_eq!(order[5].1, Place::Outdated);
    }
}
