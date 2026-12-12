//! The cells the view holds: pages of `PAGE_ROWS` rows by `BLOCK_COLUMNS` columns, fetched as the view scrolls and
//! dropped least recently used first. A page is keyed by its place in the view's order, so a new sort or filter starts
//! a new set (`clear`).

use std::collections::{HashMap, HashSet};
use std::ops::Range;
use std::sync::Arc;

use gpui::SharedString;

use super::data::Row;

pub const PAGE_ROWS: u64 = 100;
pub const BLOCK_COLUMNS: usize = 50;
/// About 64 pages of 100 x 50 cells stay; a screen needs 2 to 4.
const KEEP: usize = 64;
/// Fetches in flight at once: the newest wanted pages go first.
pub const IN_FLIGHT: usize = 3;

/// A page's place: its first row in the view's order divided by `PAGE_ROWS`, and its column block.
pub type Key = (u64, usize);

pub struct Page {
    pub rows: Vec<Arc<Shown>>,
    used: u64,
}

/// A row as the table draws it: each cell on one line, and whether it reads as a number (drawn right-aligned).
pub struct Shown {
    pub row: u64,
    pub cells: Vec<Cell>,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Cell {
    pub text: SharedString,
    pub numeric: bool,
    pub cut: bool,
}

impl Shown {
    fn of(row: Row) -> Shown {
        let cut = row.cut;
        let cells = row.cells.into_iter().enumerate().map(|(i, text)| Cell { numeric: is_number(&text), text: one_line(text).into(), cut: cut.contains(&(i as u32)) }).collect();
        Shown { row: row.row, cells }
    }
}

/// A cell's text on one line: line breaks show as a return mark, tabs as spaces.
pub fn one_line(text: String) -> String {
    if !text.contains(['\n', '\r', '\t']) {
        return text;
    }
    text.replace("\r\n", "\n").replace('\r', "\n").replace('\n', " \u{21B5} ").replace('\t', " ")
}

/// Whether a cell reads as a number: digits with an optional sign, decimal point, exponent or thousands commas.
pub fn is_number(text: &str) -> bool {
    let t = text.trim();
    if t.is_empty() || t.len() > 40 {
        return false;
    }
    let plain: String = t.chars().filter(|c| *c != ',' && *c != '_').collect();
    plain.parse::<f64>().is_ok() && plain.bytes().any(|b| b.is_ascii_digit())
}

static EMPTY: std::sync::LazyLock<Cell> = std::sync::LazyLock::new(|| Cell { text: SharedString::default(), numeric: false, cut: false });

#[derive(Default)]
pub struct Pages {
    pages: HashMap<Key, Page>,
    asked: HashSet<Key>,
    clock: u64,
}

impl Pages {
    /// The row shown at `index` of the view, with its cells of the column block at `column`, if its page is here.
    pub fn row(&self, index: u64, column: usize) -> Option<&Arc<Shown>> {
        let page = self.pages.get(&(index / PAGE_ROWS, column / BLOCK_COLUMNS))?;
        page.rows.get((index % PAGE_ROWS) as usize)
    }

    /// The cell at `index`, `column`, and whether it was cut. None while its page is not here; an empty cell for a
    /// row with fewer fields.
    pub fn cell(&self, index: u64, column: usize) -> Option<&Cell> {
        let row = self.row(index, column)?;
        Some(row.cells.get(column % BLOCK_COLUMNS).unwrap_or(&EMPTY))
    }

    /// The pages the shown `rows` and `columns` need, and one page of rows either side, that are neither here nor
    /// asked for: the shown ones first. Marks them as asked.
    pub fn wanted(&mut self, rows: Range<u64>, columns: Range<usize>, total: u64) -> Vec<Key> {
        if rows.is_empty() || columns.is_empty() {
            return Vec::new();
        }
        let blocks = columns.start / BLOCK_COLUMNS..(columns.end - 1) / BLOCK_COLUMNS + 1;
        let first = rows.start / PAGE_ROWS;
        let last = (rows.end - 1) / PAGE_ROWS;
        let mut keys: Vec<Key> = Vec::new();
        let pages_total = total.div_ceil(PAGE_ROWS);
        let around = [first.checked_sub(1), Some(last + 1).filter(|p| *p < pages_total)];
        for page in (first..=last).chain(around.into_iter().flatten()) {
            for block in blocks.clone() {
                let key = (page, block);
                if !self.pages.contains_key(&key) && !self.asked.contains(&key) {
                    keys.push(key);
                }
            }
        }
        // The rest is held back until a fetch ends, so a fast scroll never queues pages it has left.
        let free = IN_FLIGHT.saturating_sub(self.asked.len());
        keys.truncate(free);
        self.asked.extend(keys.iter().copied());
        for key in (first..=last).flat_map(|p| blocks.clone().map(move |b| (p, b))) {
            self.touch(key);
        }
        keys
    }

    fn touch(&mut self, key: Key) {
        self.clock += 1;
        if let Some(page) = self.pages.get_mut(&key) {
            page.used = self.clock;
        }
    }

    /// Takes a fetched page in. A page with fewer rows than `PAGE_ROWS` before the table's end is kept as it is; the
    /// view drops such pages when more rows are indexed (`drop_short`).
    pub fn put(&mut self, key: Key, rows: Vec<Row>) {
        self.asked.remove(&key);
        self.clock += 1;
        self.pages.insert(key, Page { rows: rows.into_iter().map(|r| Arc::new(Shown::of(r))).collect(), used: self.clock });
        while self.pages.len() > KEEP {
            let Some(oldest) = self.pages.iter().min_by_key(|(_, p)| p.used).map(|(k, _)| *k) else { break };
            self.pages.remove(&oldest);
        }
    }

    /// A fetch failed: the page may be asked for again.
    pub fn failed(&mut self, key: Key) {
        self.asked.remove(&key);
    }

    /// Drops pages that ended short of `PAGE_ROWS` rows: the index has grown past them.
    pub fn drop_short(&mut self) {
        self.pages.retain(|_, p| p.rows.len() as u64 == PAGE_ROWS);
    }

    /// Forgets every page: the order changed or the file did. Fetches in flight are ignored when they land, by the
    /// generation the view keeps.
    pub fn clear(&mut self) {
        self.pages.clear();
        self.asked.clear();
    }

    #[cfg(test)]
    pub fn len(&self) -> usize {
        self.pages.len()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn rows(from: u64, count: u64, cells: usize) -> Vec<Row> {
        (from..from + count).map(|r| Row { row: r, cells: (0..cells).map(|c| format!("{r}:{c}")).collect(), cut: vec![] }).collect()
    }

    #[test]
    fn the_shown_pages_are_wanted_first_and_at_most_in_flight() {
        let mut pages = Pages::default();
        let wanted = pages.wanted(150..180, 0..10, 10_000);
        assert_eq!(wanted, [(1, 0), (0, 0), (2, 0)]);
        assert!(pages.wanted(150..180, 0..10, 10_000).is_empty(), "asked pages are not asked again, and none is free");
        pages.put((1, 0), rows(100, 100, 10));
        assert_eq!(pages.cell(150, 3).map(|c| c.text.as_ref()), Some("150:3"));
        assert_eq!(pages.cell(150, 60), None, "another column block");
        assert_eq!(pages.wanted(150..180, 40..60, 10_000), [(1, 1)], "one free slot, the shown block first");
    }

    #[test]
    fn a_row_with_fewer_fields_reads_as_empty_cells_and_cut_cells_say_so() {
        let mut pages = Pages::default();
        pages.put((0, 0), vec![Row { row: 0, cells: vec!["a".into(), "long".into(), "1,234.5".into(), "two\nlines".into()], cut: vec![1] }]);
        let cell = |c| pages.cell(0, c).map(|c| (c.text.to_string(), c.numeric, c.cut));
        assert_eq!(cell(1), Some(("long".into(), false, true)));
        assert_eq!(cell(2), Some(("1,234.5".into(), true, false)));
        assert_eq!(cell(3), Some(("two \u{21B5} lines".into(), false, false)));
        assert_eq!(cell(5), Some((String::new(), false, false)));
        assert!(pages.cell(1, 0).is_none());
        assert!(!is_number("1.2.3") && !is_number("-") && is_number("-3e5") && !is_number("NaN"));
    }

    #[test]
    fn short_pages_go_when_the_index_grows_and_old_pages_when_too_many() {
        let mut pages = Pages::default();
        pages.put((0, 0), rows(0, 100, 1));
        pages.put((1, 0), rows(100, 40, 1));
        pages.drop_short();
        assert_eq!((pages.cell(0, 0).is_some(), pages.cell(100, 0).is_some()), (true, false));
        for p in 0..(KEEP as u64 + 10) {
            pages.put((p, 0), rows(p * 100, 100, 1));
        }
        assert_eq!(pages.len(), KEEP);
        assert!(pages.cell(0, 0).is_none(), "the least used page went");
    }
}
