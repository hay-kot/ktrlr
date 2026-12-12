//! A sorted or filtered view of a table: the data rows it shows, in the order it shows them. One pass over the file
//! builds it, on the caller's thread.

use std::cmp::Ordering as Cmp;
use std::sync::atomic::AtomicBool;

use crate::{Error, Table, field_at, trim_cr};

/// The rows a view shows, as data row numbers in shown order.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct Order {
    rows: Vec<u32>,
}

/// A view's sort: by one column, ascending unless `descending`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct Sort {
    pub column: usize,
    pub descending: bool,
}

impl Order {
    pub fn len(&self) -> usize {
        self.rows.len()
    }

    pub fn is_empty(&self) -> bool {
        self.rows.is_empty()
    }

    /// The data rows shown at `from..from + count`.
    pub fn slice(&self, from: u64, count: usize) -> Vec<u64> {
        let from = (from as usize).min(self.rows.len());
        let to = from.saturating_add(count).min(self.rows.len());
        self.rows[from..to].iter().map(|r| *r as u64).collect()
    }

    /// Bytes the order holds in memory.
    pub fn bytes(&self) -> usize {
        self.rows.capacity() * std::mem::size_of::<u32>()
    }

    /// The rows of `table` that contain `filter` (ASCII case folded, anywhere in the row's text), sorted by `sort`.
    /// Ties and empty cells keep file order; empty cells sort last either way. A column whose every non-empty cell is
    /// a number sorts as numbers, any other as text with ASCII case folded. Run it once the index is complete.
    pub fn build(table: &Table, sort: Option<Sort>, filter: Option<&str>, cancel: &AtomicBool) -> Result<Order, Error> {
        let delimiter = table.format().delimiter;
        let needle = filter.filter(|f| !f.is_empty()).map(|f| f.to_ascii_lowercase().into_bytes());
        let finder = needle.as_deref().map(memchr::memmem::Finder::new);
        let mut folded = Vec::new();
        let mut rows: Vec<u32> = Vec::new();
        let mut keys = Keys::default();
        table.each_row(cancel, |row, bytes| {
            if let Some(finder) = &finder {
                folded.clear();
                folded.extend(bytes.iter().map(u8::to_ascii_lowercase));
                if finder.find(&folded).is_none() {
                    return true;
                }
            }
            if let Some(sort) = sort {
                let row_bytes = trim_cr(bytes);
                keys.push(field_at(row_bytes, delimiter, sort.column).as_deref().unwrap_or_default());
            }
            rows.push(row as u32);
            true
        })?;
        if let Some(sort) = sort {
            keys.sort(&mut rows, sort.descending);
        }
        Ok(Order { rows })
    }
}

/// The sort keys of the kept rows, in keep order: text in one arena, and numbers while every cell parses as one.
#[derive(Default)]
struct Keys {
    text: Vec<u8>,
    /// Where each key's text ends in `text`.
    ends: Vec<u64>,
    numbers: Vec<f64>,
    numeric: bool,
    seen_any: bool,
}

impl Keys {
    fn push(&mut self, cell: &[u8]) {
        if !self.seen_any {
            self.numeric = true;
            self.seen_any = true;
        }
        let trimmed = cell.trim_ascii();
        if self.numeric {
            if trimmed.is_empty() {
                self.numbers.push(f64::NAN);
            } else {
                match std::str::from_utf8(trimmed).ok().and_then(|s| s.parse::<f64>().ok()).filter(|n| !n.is_nan()) {
                    Some(n) => self.numbers.push(n),
                    None => {
                        self.numeric = false;
                        self.numbers = Vec::new();
                    }
                }
            }
        }
        self.text.extend(trimmed.iter().map(u8::to_ascii_lowercase));
        self.ends.push(self.text.len() as u64);
    }

    fn text_of(&self, i: usize) -> &[u8] {
        let start = if i == 0 { 0 } else { self.ends[i - 1] as usize };
        &self.text[start..self.ends[i] as usize]
    }

    /// Sorts `rows` (kept rows, in keep order, as long as the keys) by key.
    fn sort(&self, rows: &mut [u32], descending: bool) {
        let mut places: Vec<u32> = (0..rows.len() as u32).collect();
        let direct = |c: Cmp| if descending { c.reverse() } else { c };
        if self.numeric {
            places.sort_unstable_by(|a, b| {
                let (x, y) = (self.numbers[*a as usize], self.numbers[*b as usize]);
                match (x.is_nan(), y.is_nan()) {
                    (true, true) => Cmp::Equal,
                    (true, false) => Cmp::Greater,
                    (false, true) => Cmp::Less,
                    _ => direct(x.total_cmp(&y)),
                }
                .then(a.cmp(b))
            });
        } else {
            places.sort_unstable_by(|a, b| {
                let (x, y) = (self.text_of(*a as usize), self.text_of(*b as usize));
                match (x.is_empty(), y.is_empty()) {
                    (true, true) => Cmp::Equal,
                    (true, false) => Cmp::Greater,
                    (false, true) => Cmp::Less,
                    _ => direct(x.cmp(y)),
                }
                .then(a.cmp(b))
            });
        }
        let kept: Vec<u32> = rows.to_vec();
        for (slot, place) in rows.iter_mut().zip(places) {
            *slot = kept[place as usize];
        }
    }
}
