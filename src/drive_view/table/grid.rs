//! The table's geometry: column edges, the rows and columns a viewport shows, and what a point hits. Rows are all one
//! height and columns are laid out by their widths, so every lookup is arithmetic or a binary search, whatever the size.
//! Vertical offsets are f64: ten million rows are hundreds of millions of pixels, past f32's whole numbers.

use std::ops::Range;

/// Where each column starts, from the left of the first column, and where the last one ends.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Columns {
    edges: Vec<f32>,
}

impl Columns {
    pub fn new(widths: impl IntoIterator<Item = f32>) -> Columns {
        let mut edges = vec![0.0];
        for w in widths {
            edges.push(edges.last().copied().unwrap_or(0.0) + w);
        }
        Columns { edges }
    }

    pub fn len(&self) -> usize {
        self.edges.len() - 1
    }

    pub fn width(&self) -> f32 {
        self.edges.last().copied().unwrap_or(0.0)
    }

    pub fn left(&self, column: usize) -> f32 {
        self.edges[column.min(self.len())]
    }

    pub fn right(&self, column: usize) -> f32 {
        self.edges[(column + 1).min(self.len())]
    }

    /// The column under `x` (from the first column's left), if any.
    pub fn at(&self, x: f32) -> Option<usize> {
        if x < 0.0 || x >= self.width() {
            return None;
        }
        Some(self.edges.partition_point(|e| *e <= x) - 1)
    }

    /// The columns any part of which shows between `from` and `from + width`.
    pub fn shown(&self, from: f32, width: f32) -> Range<usize> {
        if self.len() == 0 || width <= 0.0 {
            return 0..0;
        }
        let first = self.edges.partition_point(|e| *e <= from).saturating_sub(1).min(self.len());
        let last = self.edges.partition_point(|e| *e < from + width).min(self.len());
        first..last.max(first)
    }

    /// The column whose right edge is within `slop` of `x`: the one a drag there resizes.
    pub fn edge_near(&self, x: f32, slop: f32) -> Option<usize> {
        let i = self.edges.partition_point(|e| *e < x - slop);
        (i >= 1 && i < self.edges.len() && (self.edges[i] - x).abs() <= slop).then(|| i - 1)
    }
}

/// The rows any part of which shows in a viewport `height` tall, scrolled `top` down, of `rows` rows `row_height` tall.
pub fn shown_rows(top: f64, height: f32, row_height: f32, rows: u64) -> Range<u64> {
    if rows == 0 || height <= 0.0 {
        return 0..0;
    }
    let h = row_height as f64;
    let first = (top / h).floor().max(0.0) as u64;
    let last = ((top + height as f64) / h).ceil() as u64;
    first.min(rows)..last.min(rows)
}

/// The row under `y` (from the first row's top, scrolled `top` down).
pub fn row_at(top: f64, y: f32, row_height: f32, rows: u64) -> Option<u64> {
    let at = top + y as f64;
    if at < 0.0 {
        return None;
    }
    let row = (at / row_height as f64).floor() as u64;
    (row < rows).then_some(row)
}

/// The furthest a scroll goes: the content past the viewport, or 0.
pub fn max_scroll(content: f64, viewport: f64) -> f64 {
    (content - viewport).max(0.0)
}

/// The scroll offset that brings `[start, end)` into a viewport `size` long scrolled to `at`: unchanged when it shows.
pub fn reveal(at: f64, size: f64, start: f64, end: f64) -> f64 {
    if start < at {
        start
    } else if end > at + size {
        (end - size).min(start)
    } else {
        at
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn columns_find_what_shows_and_what_a_point_hits() {
        let c = Columns::new([10.0, 20.0, 30.0]);
        assert_eq!((c.len(), c.width(), c.left(1), c.right(1)), (3, 60.0, 10.0, 30.0));
        assert_eq!([c.at(-1.0), c.at(0.0), c.at(9.9), c.at(10.0), c.at(59.0), c.at(60.0)], [None, Some(0), Some(0), Some(1), Some(2), None]);
        assert_eq!(c.shown(0.0, 10.0), 0..1, "an edge that only touches does not show the next column");
        assert_eq!(c.shown(5.0, 10.0), 0..2);
        assert_eq!(c.shown(30.0, 100.0), 2..3);
        assert_eq!(c.shown(70.0, 10.0), 3..3, "past the last column");
        assert_eq!(Columns::new([]).shown(0.0, 100.0), 0..0);
        assert_eq!([c.edge_near(29.0, 3.0), c.edge_near(25.0, 3.0), c.edge_near(61.0, 3.0), c.edge_near(1.0, 3.0)], [Some(1), None, Some(2), None]);
    }

    #[test]
    fn rows_are_found_by_arithmetic_at_any_depth() {
        assert_eq!(shown_rows(0.0, 100.0, 20.0, 1000), 0..5);
        assert_eq!(shown_rows(10.0, 100.0, 20.0, 1000), 0..6);
        assert_eq!(shown_rows(0.0, 100.0, 20.0, 3), 0..3);
        let deep = 9_999_990.0 * 24.0;
        assert_eq!(shown_rows(deep, 240.0, 24.0, 10_000_000), 9_999_990..10_000_000, "f64 keeps whole rows past f32's range");
        assert_eq!(row_at(deep, 30.0, 24.0, 10_000_000), Some(9_999_991));
        assert_eq!(row_at(0.0, 100.0, 20.0, 3), None);
    }

    #[test]
    fn reveal_moves_only_as_far_as_needed() {
        assert_eq!(reveal(100.0, 50.0, 110.0, 120.0), 100.0);
        assert_eq!(reveal(100.0, 50.0, 80.0, 90.0), 80.0);
        assert_eq!(reveal(100.0, 50.0, 160.0, 170.0), 120.0);
        assert_eq!(reveal(100.0, 50.0, 100.0, 400.0), 100.0, "a cell taller than the view shows its start");
        assert_eq!(max_scroll(100.0, 300.0), 0.0);
    }
}
