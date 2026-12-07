//! The Drive pane's search: a field above the tree, a debounced `drive.search` of the shown project, and
//! the hits drawn in the tree's well in place of Recent and Files. Opening a hit keeps the query's words, and
//! the reader paints them once the document's parse has landed (`comments::paint_marks`, which also paints comments).

use crate::ui::list_nav::{self, Edge, Nav, NavKey};
use crate::ui::tokens;
use std::ops::Range;
use std::time::Duration;

use gpui::prelude::FluentBuilder as _;
use gpui::*;
use gpui_base::input::{InputEvent, InputState};

use super::DriveView;
use super::data::{Found, Hit};
use crate::settings::{color as c, z};
use crate::ui;

const DEBOUNCE: Duration = Duration::from_millis(150);
/// A hit is two lines of text and a title line, so the list never changes height with its content.
const HIT_HEIGHT: f32 = 52.0;
/// The field's row: fixed, so the tree under it does not move when a query starts.
const FIELD_ROW_HEIGHT: f32 = crate::ui::shell::BAR;

pub(super) struct Search {
    pub(super) input: Entity<InputState>,
    /// The field's text, trimmed, as of the last change.
    pub(super) query: String,
    /// The last reply, kept while the next one loads so the list does not blink between keystrokes.
    pub(super) results: Option<Result<Found, String>>,
    pub(super) selected: usize,
    scroll: ScrollHandle,
    debounce: Option<Task<()>>,
}

impl Search {
    pub(super) fn new(window: &mut Window, cx: &mut Context<DriveView>) -> (Search, Subscription) {
        let input = cx.new(|cx| InputState::new(window, cx).placeholder("Search documents"));
        let change = cx.subscribe_in(&input, window, |this, _, event: &InputEvent, window, cx| {
            if let InputEvent::Change = event {
                this.query_changed(window, cx);
            }
        });
        (
            Search {
                input,
                query: String::new(),
                results: None,
                selected: 0,
                scroll: ScrollHandle::new(),
                debounce: None,
            },
            change,
        )
    }

    fn active(&self) -> bool {
        !self.query.is_empty()
    }

    fn hits(&self) -> &[Hit] {
        match &self.results {
            Some(Ok(found)) => &found.hits,
            _ => &[],
        }
    }
}

/// What an open from search keeps: the words to paint in the document, once it has rendered.
pub(super) struct Find {
    pub(super) terms: Vec<String>,
    path: String,
    /// The first word has been scrolled to.
    pub(super) applied: bool,
    /// What was painted, for tests: the reader's state does not expose its highlights.
    #[cfg(test)]
    pub(super) painted: Vec<Range<usize>>,
}

impl Find {
    pub(super) fn is_for(&self, path: &str) -> bool {
        self.path == path
    }
}

impl DriveView {
    fn query_changed(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let query = self.search.input.read(cx).value().trim().to_owned();
        if query == self.search.query {
            return;
        }
        self.search.query = query;
        self.search.selected = 0;
        if self.search.query.is_empty() {
            self.search.results = None;
            self.search.debounce = None;
            self.drop_find(cx);
        } else {
            self.search.debounce = Some(cx.spawn_in(window, async move |this, cx| {
                cx.background_executor().timer(DEBOUNCE).await;
                this.update_in(cx, |this, window, cx| this.run_search(window, cx))
                    .ok();
            }));
        }
        cx.notify();
    }

    /// Hits of another project must not be openable here.
    pub(super) fn search_project_changed(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.search.results = None;
        self.search.selected = 0;
        self.run_search(window, cx);
    }

    /// Asks for the current query's hits in the shown project. A reply for an older query or project is dropped.
    pub(super) fn run_search(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(project) = self.project.clone() else {
            return;
        };
        if !self.search.active() {
            return;
        }
        let query = self.search.query.clone();
        let (asked_project, asked_query) = (project.clone(), query.clone());
        self.load(
            window,
            cx,
            move |b| b.search(&project, &query),
            move |this, result, _, cx| {
                if this.search.query != asked_query
                    || this.project.as_deref() != Some(&asked_project)
                {
                    return;
                }
                this.search.results = Some(result.map_err(|e| e.message().to_owned()));
                this.search.selected = this
                    .search
                    .selected
                    .min(this.search.hits().len().saturating_sub(1));
                cx.notify();
            },
        );
    }

    pub(super) fn searching(&self) -> bool {
        self.search.active()
    }

    /// Esc: the field empties and the tree comes back.
    pub(super) fn clear_search(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.search
            .input
            .update(cx, |input, cx| input.set_value("", window, cx));
        // `set_value` sends no change event.
        self.query_changed(window, cx);
    }

    /// Keys while the field has the keyboard and a query is set. Returns whether the key was taken.
    pub(super) fn search_key(
        &mut self,
        keystroke: &Keystroke,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        if keystroke.modifiers.modified()
            || !self.search.active()
            || !self
                .search
                .input
                .read(cx)
                .focus_handle(cx)
                .is_focused(window)
        {
            return false;
        }
        let hits = list_nav::flat(self.search.hits().len());
        match keystroke.key.as_str() {
            key @ ("down" | "up") => {
                let key = if key == "up" {
                    NavKey::Up
                } else {
                    NavKey::Down
                };
                if let Nav::Move(to) = list_nav::step(
                    Some(self.search.selected),
                    key,
                    &hits,
                    list_nav::PAGE,
                    Edge::Clamp,
                ) {
                    self.search.selected = to;
                }
            }
            "enter" => self.open_hit(self.search.selected, window, cx),
            "escape" => self.clear_search(window, cx),
            _ => return false,
        }
        self.search.scroll.scroll_to_item(self.search.selected);
        cx.notify();
        true
    }

    fn open_hit(&mut self, index: usize, window: &mut Window, cx: &mut Context<Self>) {
        let Some(hit) = self.search.hits().get(index) else {
            return;
        };
        let path = hit.path.clone();
        let terms = self
            .search
            .query
            .split_whitespace()
            .map(str::to_owned)
            .collect();
        self.find = Some(Find {
            terms,
            path: path.clone(),
            applied: false,
            #[cfg(test)]
            painted: Vec::new(),
        });
        self.open_path(path, window, cx);
    }

    pub(super) fn drop_find(&mut self, cx: &mut Context<Self>) {
        if self.find.take().is_some() {
            self.comments.mark_dirty();
            self.paint_marks(cx);
        }
    }

    #[cfg(test)]
    pub(super) fn painted(&self) -> Option<Vec<Range<usize>>> {
        self.find
            .as_ref()
            .filter(|f| f.applied)
            .map(|f| f.painted.clone())
    }

    /// The field in its fixed row above the tree.
    pub(super) fn render_search_field(&self, cx: &mut Context<Self>) -> AnyElement {
        self.search
            .input
            .update(cx, |s, _| s.set_editor_style(ui::input_style()));
        let empty = self.search.input.read(cx).value().is_empty();
        let clear =
            ui::query_field::sidebar_clear("drive-search-clear".into(), empty).when(!empty, |d| {
                d.on_click(cx.listener(|this, _, window, cx| {
                    this.search
                        .input
                        .update(cx, |s, cx| s.set_value("", window, cx));
                    window.focus(&this.search.input.read(cx).focus_handle(cx), cx);
                    cx.notify();
                }))
            });
        // The Code tabs' scope row, field and all (t-vs8xubmq): the section header band, the titles' 16 px inset and a line under it.
        div()
            .flex()
            .flex_none()
            .items_center()
            .h(z(FIELD_ROW_HEIGHT))
            .pl(z(16.0))
            .pr(z(12.0))
            .bg(c("section_header"))
            .border_b_1()
            .border_color(c("border"))
            .child(ui::query_field::sidebar_search(
                "drive-search".into(),
                &self.search.input,
                clear,
            ))
            .into_any_element()
    }

    /// The hits, in the well where Recent and Files would be.
    pub(super) fn render_results(&self, cx: &mut Context<Self>) -> AnyElement {
        let found = match &self.search.results {
            None => return ui::empty_hint("Searching…").into_any_element(),
            Some(Err(e)) => {
                return ui::failed_note(
                    "drive-search-failed",
                    e.clone().into(),
                    ui::Place::List,
                    None,
                );
            }
            Some(Ok(found)) => found,
        };
        if found.hits.is_empty() {
            return div()
                .flex()
                .flex_col()
                .child(ui::empty_hint("No documents match"))
                .when(found.indexing, |d| {
                    d.child(ui::empty_hint("Still indexing"))
                })
                .into_any_element();
        }
        div()
            .id("drive-results")
            .flex()
            .flex_col()
            .overflow_y_scroll()
            .track_scroll(&self.search.scroll)
            .py(z(4.0))
            .children(
                found
                    .hits
                    .iter()
                    .enumerate()
                    .map(|(ix, hit)| self.render_hit(ix, hit, cx)),
            )
            .when(found.indexing, |d| {
                d.child(ui::empty_hint("Still indexing"))
            })
            .into_any_element()
    }

    fn render_hit(&self, ix: usize, hit: &Hit, cx: &mut Context<Self>) -> AnyElement {
        let selected = self.search.selected == ix;
        let snippet = hit.snippet.replace(['\n', '\r'], " ");
        let style = HighlightStyle {
            background_color: Some(c("search_match")),
            color: Some(c("foreground")),
            ..HighlightStyle::default()
        };
        let marks = byte_ranges(&snippet, &hit.ranges)
            .into_iter()
            .map(|r| (r, style));
        let row = div()
            .id(("drive-hit", ix))
            .debug_selector(move || format!("drive-hit-{ix}"))
            .flex()
            .flex_col()
            .flex_none()
            .justify_center()
            .gap(z(2.0))
            .h(z(HIT_HEIGHT))
            .px(z(12.0))
            .text_size(z(tokens::text::BODY))
            .text_color(c("foreground"))
            .cursor_pointer()
            .when(!selected, |d| d.hover(|s| s.bg(c("row_step"))))
            .child(
                div()
                    .flex()
                    .items_baseline()
                    .gap(z(8.0))
                    .child(
                        div()
                            .flex_none()
                            .max_w(relative(0.65))
                            .truncate()
                            .child(hit.label().to_owned()),
                    )
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .truncate()
                            .text_size(z(tokens::text::CAPTION))
                            .text_color(c("dim"))
                            .child(hit.path.clone()),
                    ),
            )
            .child(
                div()
                    .min_w_0()
                    .truncate()
                    .text_size(z(tokens::text::DETAIL))
                    .text_color(c("muted"))
                    .child(StyledText::new(snippet).with_highlights(marks)),
            )
            .on_click(cx.listener(move |this, _, window, cx| {
                this.search.selected = ix;
                this.open_hit(ix, window, cx);
            }));
        if selected {
            ui::quiet_selection(row)
        } else {
            row
        }
        .into_any_element()
    }
}

/// The daemon's snippet ranges count characters; text styling takes bytes. A range past the end is cut to it,
/// and an empty one is dropped.
pub(super) fn byte_ranges(text: &str, ranges: &[(usize, usize)]) -> Vec<Range<usize>> {
    let mut starts: Vec<usize> = text.char_indices().map(|(i, _)| i).collect();
    starts.push(text.len());
    let at = |chars: usize| starts[chars.min(starts.len() - 1)];
    ranges
        .iter()
        .map(|&(start, end)| at(start)..at(end))
        .filter(|r| r.start < r.end)
        .collect()
}

/// Where each of `terms` occurs in `text`, ignoring case, as byte ranges of `text` in order and without overlap.
pub(super) fn find_ranges(text: &str, terms: &[String]) -> Vec<Range<usize>> {
    // Lowercasing can change a character's length, so each lowered byte remembers the character it came from.
    let mut lowered = String::with_capacity(text.len());
    let mut origin: Vec<Range<usize>> = Vec::with_capacity(text.len());
    for (start, ch) in text.char_indices() {
        let span = start..start + ch.len_utf8();
        for lower in ch.to_lowercase() {
            let before = lowered.len();
            lowered.push(lower);
            origin.extend((before..lowered.len()).map(|_| span.clone()));
        }
    }
    let mut found: Vec<Range<usize>> = terms
        .iter()
        .map(|t| t.to_lowercase())
        .filter(|t| !t.is_empty())
        .flat_map(|term| {
            lowered
                .match_indices(&term)
                .map(|(at, m)| origin[at].start..origin[at + m.len() - 1].end)
                .collect::<Vec<_>>()
        })
        .collect();
    found.sort_by_key(|r| (r.start, r.end));
    let mut merged: Vec<Range<usize>> = Vec::with_capacity(found.len());
    for range in found {
        match merged.last_mut() {
            Some(last) if range.start <= last.end => last.end = last.end.max(range.end),
            _ => merged.push(range),
        }
    }
    merged
}

#[cfg(test)]
mod tests {
    use super::{byte_ranges, find_ranges};

    #[test]
    fn snippet_character_ranges_become_byte_ranges_for_non_ascii_text() {
        let text = "…så kör vi åäö nu";
        // Characters 3..6 are "kör" (the ellipsis and the å are one character each).
        let bytes = byte_ranges(text, &[(3, 6)]);
        assert_eq!(&text[bytes[0].clone()], " kö");
        let bytes = byte_ranges(text, &[(4, 7), (11, 14)]);
        assert_eq!(&text[bytes[0].clone()], "kör");
        assert_eq!(&text[bytes[1].clone()], "åäö");
    }

    #[test]
    fn a_range_past_the_snippet_is_cut_and_an_empty_one_dropped() {
        assert_eq!(byte_ranges("åb", &[(1, 9), (1, 1), (7, 9)]), vec![2..3]);
    }

    #[test]
    fn query_words_are_found_anywhere_ignoring_case_and_overlaps_merge() {
        let text = "Über Café ÜBER cafés";
        let terms = ["über".to_owned(), "caf".to_owned(), "afé".to_owned()];
        let ranges: Vec<&str> = find_ranges(text, &terms)
            .into_iter()
            .map(|r| &text[r])
            .collect();
        assert_eq!(ranges, vec!["Über", "Café", "ÜBER", "café"]);
    }
}
