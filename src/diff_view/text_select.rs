//! Text selection in the diff's code columns. A press on the code (not the line numbers, which start a
//! line comment) and a drag select text like any text view, and Cmd-C (Ctrl-C off macOS) copies it.
//! The selection is model state: it names stream items and character offsets, so the copy reads the
//! rows and not what happens to be drawn, and a long selection copies rows that are scrolled away.

use std::ops::Range;
use std::rc::Rc;

use gpui::*;

use super::stream::{Item, TAB};
use crate::settings::color as c;

/// The code a selection runs over: both sides of a unified diff, or one side of a split one.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Column {
    Unified,
    Old,
    New,
}

/// A place in a row's drawn text (`shown_text`: tabs as spaces), in bytes.
#[derive(Clone, Debug, PartialEq)]
pub struct TextPos {
    pub item: Item,
    /// The item's place in the stream.
    pub ix: usize,
    pub offset: usize,
}

impl TextPos {
    fn at(&self) -> (usize, usize) {
        (self.ix, self.offset)
    }
}

#[derive(Clone, Debug, PartialEq)]
pub struct TextSelection {
    pub column: Column,
    pub anchor: TextPos,
    pub head: TextPos,
    /// The button is still down.
    pub dragging: bool,
}

impl TextSelection {
    pub fn start(column: Column, at: TextPos) -> Self {
        TextSelection { column, anchor: at.clone(), head: at, dragging: true }
    }

    pub fn is_empty(&self) -> bool {
        self.anchor.at() == self.head.at()
    }

    /// The two ends, first in the stream first.
    pub fn ordered(&self) -> ((usize, usize), (usize, usize)) {
        let (a, h) = (self.anchor.at(), self.head.at());
        if a <= h { (a, h) } else { (h, a) }
    }

    /// The part of a row's drawn text the selection covers.
    pub fn range_in(&self, column: Column, ix: usize, shown: &str) -> Option<Range<usize>> {
        let ((first, from), (last, to)) = self.ordered();
        if self.column != column || ix < first || ix > last {
            return None;
        }
        let from = if ix == first { from } else { 0 };
        let to = if ix == last { to } else { shown.len() };
        let (from, to) = (shown.floor_char_boundary(from), shown.floor_char_boundary(to));
        (from < to).then_some(from..to)
    }

    /// Points both ends at the same lines in a new stream. False when one of them is gone.
    pub fn follow(&mut self, items: &[Item]) -> bool {
        let find = |pos: &TextPos| items.iter().position(|i| *i == pos.item);
        match (find(&self.anchor), find(&self.head)) {
            (Some(anchor), Some(head)) => {
                self.anchor.ix = anchor;
                self.head.ix = head;
                true
            }
            _ => false,
        }
    }

    /// The text of `lines` (stream place and the row's own text) that the selection covers, one row to a line.
    pub fn text<'a>(&self, lines: impl IntoIterator<Item = (usize, &'a str)>) -> String {
        copy_text(lines, self.ordered())
    }
}

/// The part of each line between two places, joined by newlines. Places count bytes of the drawn text, where a tab is
/// `TAB`; the copy keeps the tab. A line that is not between the places is left out.
pub fn copy_text<'a>(lines: impl IntoIterator<Item = (usize, &'a str)>, (start, end): ((usize, usize), (usize, usize))) -> String {
    let mut out = Vec::new();
    for (ix, text) in lines {
        if ix < start.0 || ix > end.0 {
            continue;
        }
        let from = if ix == start.0 { start.1 } else { 0 };
        let to = if ix == end.0 { end.1 } else { usize::MAX };
        out.push(&text[original_offset(text, from, false)..original_offset(text, to, true)]);
    }
    out.join("\n")
}

/// Where a place in the drawn text falls in the row's own text. A place inside a tab takes the whole tab.
fn original_offset(text: &str, shown: usize, round_up: bool) -> usize {
    let mut seen = 0;
    for (i, ch) in text.char_indices() {
        let width = if ch == '\t' { TAB.len() } else { ch.len_utf8() };
        if shown <= seen {
            return i;
        }
        if shown < seen + width {
            return if round_up { i + ch.len_utf8() } else { i };
        }
        seen += width;
    }
    text.len()
}

#[cfg(test)]
mod tests {
    // Not `super::*`: gpui's glob import brings its own `test` attribute.
    use super::{Column, Item, TAB, TextPos, TextSelection, copy_text};

    fn lines<'a>(texts: &[&'a str]) -> Vec<(usize, &'a str)> {
        texts.iter().copied().enumerate().collect()
    }

    #[test]
    fn a_selection_over_several_rows_takes_the_end_of_the_first_all_of_the_middle_and_the_start_of_the_last() {
        let rows = lines(&["let alpha = 1;", "middle", "omega();"]);
        assert_eq!(copy_text(rows.clone(), ((0, 4), (2, 5))), "alpha = 1;\nmiddle\nomega");
        assert_eq!(copy_text(rows, ((1, 0), (1, 3))), "mid");
    }

    #[test]
    fn rows_outside_the_places_and_gaps_in_the_stream_are_left_out() {
        let rows = vec![(1, "one"), (4, "four"), (6, "six"), (9, "nine")];
        assert_eq!(copy_text(rows, ((2, 0), (6, 2))), "four\nsi");
    }

    #[test]
    fn an_empty_row_copies_as_an_empty_line_and_a_place_past_the_end_stops_at_the_end() {
        assert_eq!(copy_text(lines(&["a", "", "b"]), ((0, 0), (2, 1))), "a\n\nb");
        assert_eq!(copy_text(lines(&["abc"]), ((0, 1), (0, 99))), "bc");
    }

    #[test]
    fn places_count_a_tab_as_the_spaces_it_is_drawn_with_and_the_copy_keeps_the_tab() {
        let row = "\tfoo\tbar";
        let shown = crate::diff_view::stream::shown_text(row);
        assert_eq!(&shown[TAB.len()..TAB.len() + 3], "foo");
        assert_eq!(copy_text(lines(&[row]), ((0, TAB.len()), (0, TAB.len() + 3))), "foo");
        assert_eq!(copy_text(lines(&[row]), ((0, 0), (0, shown.len()))), row);
        assert_eq!(copy_text(lines(&[row]), ((0, 2), (0, TAB.len() + 3))), "\tfoo", "a place inside a tab takes the whole tab");
    }

    #[test]
    fn multibyte_text_is_cut_on_characters() {
        assert_eq!(copy_text(lines(&["h\u{e9}llo w\u{f6}rld"]), ((0, 1), (0, 4))), "\u{e9}l");
    }

    #[test]
    fn the_selected_part_of_a_row_follows_the_places_and_the_column() {
        let at = |ix, offset| TextPos { item: Item::Row(0, 0, ix), ix, offset };
        let mut sel = TextSelection::start(Column::Unified, at(2, 3));
        sel.head = at(0, 2);
        assert_eq!(sel.range_in(Column::Unified, 0, "abcdef"), Some(2..6));
        assert_eq!(sel.range_in(Column::Unified, 1, "abcdef"), Some(0..6));
        assert_eq!(sel.range_in(Column::Unified, 2, "abcdef"), Some(0..3));
        assert_eq!(sel.range_in(Column::Unified, 3, "abcdef"), None);
        assert_eq!(sel.range_in(Column::Old, 1, "abcdef"), None, "another column is not selected");
        assert_eq!(sel.range_in(Column::Unified, 1, ""), None, "an empty row has nothing to paint");
    }

    #[test]
    fn a_selection_follows_its_rows_to_a_new_stream_and_goes_when_one_is_gone() {
        let at = |ix, row| TextPos { item: Item::Row(0, 0, row), ix, offset: 0 };
        let mut sel = TextSelection::start(Column::Unified, at(1, 4));
        sel.head = at(2, 5);
        assert!(sel.follow(&[Item::Header(0), Item::Row(0, 0, 3), Item::Row(0, 0, 4), Item::Row(0, 0, 5)]));
        assert_eq!((sel.anchor.ix, sel.head.ix), (2, 3));
        assert!(!sel.follow(&[Item::Header(0), Item::Row(0, 0, 4)]));
    }
}

/// What one drawn row does with the pointer and which part of its text is selected.
#[derive(Clone)]
pub struct TextHook {
    range: Option<Range<usize>>,
    press: Rc<dyn Fn(usize, &mut Window, &mut App)>,
    drag: Rc<dyn Fn(usize, &mut App)>,
}

impl TextHook {
    pub fn new(range: Option<Range<usize>>, press: Rc<dyn Fn(usize, &mut Window, &mut App)>, drag: Rc<dyn Fn(usize, &mut App)>) -> Self {
        TextHook { range, press, drag }
    }

    /// The row's syntax colors with the selected part on the theme's selection color.
    pub fn paint(&self, spans: Vec<(Range<usize>, HighlightStyle)>) -> Vec<(Range<usize>, HighlightStyle)> {
        let Some(range) = self.range.clone() else { return spans };
        let selected = HighlightStyle { background_color: Some(c("selection")), ..HighlightStyle::default() };
        combine_highlights(spans, [(range, selected)]).collect()
    }

    /// The code column: a press on it puts the selection's start at the character under the pointer.
    pub fn code(&self, code: Div, layout: &TextLayout) -> Div {
        let (press, layout) = (self.press.clone(), layout.clone());
        code.cursor_text().on_mouse_down(MouseButton::Left, move |event, window, cx| press(offset_at(&layout, event.position), window, cx))
    }

    /// The whole row (or half): while the button is down, the pointer over it moves the selection's end. The pointer over the
    /// line numbers counts too, as the start of the line.
    pub fn row(&self, row: Div, layout: &TextLayout) -> Div {
        let (drag, layout) = (self.drag.clone(), layout.clone());
        row.on_mouse_move(move |event, _, cx| {
            if event.pressed_button == Some(MouseButton::Left) {
                drag(offset_at(&layout, event.position), cx);
            }
        })
    }
}

/// The byte of the text under the pointer, or the nearest one: before the start or past the end of a line is its start or end.
fn offset_at(layout: &TextLayout, position: Point<Pixels>) -> usize {
    layout.index_for_position(position).unwrap_or_else(|nearest| nearest).min(layout.len())
}
