//! A long tree builds only the rows near its scroll position.
//!
//! With 100 sessions the sessions tree has 300+ rows, and building and laying
//! out each of them on every scroll frame made scrolling choppy. Rows have a
//! fixed height by kind (`tree::SESSIONS`), so the rows out of view become two spacers of the
//! same total height: the scroll range, the section's measured height and
//! every row's position stay what they were.

use crate::sessions::tree::{NodeId, Row, Well};
use crate::ui::tree::SESSIONS;
use std::ops::Range;

/// A repo's or workspace's well (t-qerkojzh): this far in from the sidebar's edges, this far below what is above
/// it, and this much room under its last row, so a selection stays clear of its rounded corners.
pub(super) const WELL_INSET: f32 = 6.0;
pub(super) const WELL_GAP: f32 = 8.0;
pub(super) const WELL_END: f32 = 4.0;
/// A group header inside its well: taller than a row, for its larger name, with no gap above it.
pub(super) const WELL_HEADER: f32 = 34.0;

/// The viewport assumed before the list has been laid out once.
pub(super) const FIRST_VIEWPORT: f32 = 1200.0;

/// A row's height before zoom, gap above included. Keep it in step with the row builders (`tree_shape`,
/// `terminal_row_body`): the `sidebar_rows_window` test checks them against the rows drawn.
pub(super) fn row_height(row: &Row, well: Option<Well>) -> f32 {
    let row = match (&row.id, well) {
        (_, Some(Well { top: true, .. })) => WELL_GAP + WELL_HEADER,
        (NodeId::Terminal { .. }, _) => SESSIONS.leaf_height(),
        _ => SESSIONS.box_step(),
    };
    row + if well.is_some_and(|w| w.bottom) { WELL_END } else { 0.0 }
}

#[derive(Debug, PartialEq)]
pub(super) struct InView {
    pub rows: Range<usize>,
    /// The height of the rows before `rows`.
    pub above: f32,
    /// The height of the rows after `rows`.
    pub below: f32,
}

/// The rows to build for a list scrolled `top` px down a `viewport` px window:
/// those in view and a viewport's worth on each side, so a fast wheel never
/// shows a gap before the next frame.
pub(super) fn in_view(heights: &[f32], top: f32, viewport: f32) -> InView {
    let (from, to) = (top - viewport, top + 2.0 * viewport);
    let (mut y, mut start, mut above) = (0.0, heights.len(), 0.0);
    let mut end = heights.len();
    for (i, h) in heights.iter().enumerate() {
        if start == heights.len() && y + h > from {
            start = i;
            above = y;
        }
        if y >= to {
            end = i;
            break;
        }
        y += h;
    }
    if start == heights.len() {
        above = heights.iter().sum();
    }
    let start = start.min(end);
    let below = heights[end..].iter().sum();
    InView { rows: start..end, above, below }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_the_rows_near_the_viewport_are_built_and_the_spacers_keep_the_height() {
        let heights = vec![10.0; 100];
        let at_top = in_view(&heights, 0.0, 50.0);
        assert_eq!(at_top, InView { rows: 0..10, above: 0.0, below: 900.0 });

        let middle = in_view(&heights, 500.0, 50.0);
        assert_eq!(middle, InView { rows: 45..60, above: 450.0, below: 400.0 });
        assert_eq!(middle.above + middle.rows.len() as f32 * 10.0 + middle.below, 1000.0);

        let bottom = in_view(&heights, 950.0, 50.0);
        assert_eq!(bottom, InView { rows: 90..100, above: 900.0, below: 0.0 });

        assert_eq!(in_view(&[], 0.0, 50.0), InView { rows: 0..0, above: 0.0, below: 0.0 });
        assert_eq!(in_view(&heights, 5000.0, 50.0), InView { rows: 100..100, above: 1000.0, below: 0.0 }, "past the end: nothing to build, the height kept");
    }

    #[test]
    fn a_row_cut_by_the_window_edge_is_built() {
        let heights = [34.0, 28.0, 28.0, 34.0];
        // A 30 px viewport at 40 px down: the window reaches back to 10 px and on to 100 px.
        assert_eq!(in_view(&heights, 40.0, 30.0).rows, 0..4);
        assert_eq!(in_view(&heights, 95.0, 10.0).rows, 2..4, "the third row ends at 90 px, in the 85 px reach");
        assert_eq!(in_view(&heights, 100.0, 10.0).rows, 3..4, "and is out of the 90 px reach");
    }
}
