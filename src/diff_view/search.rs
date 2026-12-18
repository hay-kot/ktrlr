//! Search in the diff: where the query occurs in the rows the stream shows. Pure, so tests need no window.

use std::ops::Range;

/// One occurrence: the stream item, the side (0 for one column and the old side, 1 for the new
/// side) and the byte range in the row's shown text.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Match {
    pub item: usize,
    pub side: u8,
    pub range: Range<usize>,
}

/// Every match in `texts` (item, side, shown text), in stream order.
pub fn find(texts: impl IntoIterator<Item = (usize, u8, String)>, query: &str) -> Vec<Match> {
    texts.into_iter().flat_map(|(item, side, text)| crate::text_search::occurrences(&text, query).into_iter().map(move |range| Match { item, side, range })).collect()
}

/// The match to show after `current` when stepping `by` (1 or -1), wrapping at the ends. With
/// none shown yet, the first match at or after the item at the top (or the last one before it).
pub fn step(matches: &[Match], current: Option<usize>, top: usize, by: isize) -> Option<usize> {
    if matches.is_empty() {
        return None;
    }
    let count = matches.len() as isize;
    Some(match current {
        Some(at) => (at as isize + by).rem_euclid(count) as usize,
        None if by >= 0 => matches.iter().position(|m| m.item >= top).unwrap_or(0),
        None => matches.iter().rposition(|m| m.item < top).unwrap_or(matches.len() - 1),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn stepping_starts_at_the_top_and_wraps() {
        let m = |item| Match { item, side: 0, range: 0..1 };
        let matches = [m(2), m(5), m(9)];
        assert_eq!(step(&matches, None, 4, 1), Some(1), "the first at or after the top");
        assert_eq!(step(&matches, None, 4, -1), Some(0), "the last before the top");
        assert_eq!(step(&matches, None, 10, 1), Some(0), "none after the top: the first");
        assert_eq!(step(&matches, Some(2), 0, 1), Some(0));
        assert_eq!(step(&matches, Some(0), 0, -1), Some(2));
        assert_eq!(step(&[], None, 0, 1), None);
    }
}
