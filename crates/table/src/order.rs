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
        let total = table.progress().rows;
        if total > u32::MAX as u64 {
            return Err(Error::TooManyRows(total));
        }
        let delimiter = table.format().delimiter;
        let needle = filter.filter(|f| !f.is_empty()).map(|f| f.to_ascii_lowercase().into_bytes());
        let finder = needle.as_deref().map(memchr::memmem::Finder::new);
        let mut folded = Vec::new();
        let mut rows: Vec<u32> = Vec::new();
        let mut keep = |bytes: &[u8]| match &finder {
            Some(finder) => {
                folded.clear();
                folded.extend(bytes.iter().map(u8::to_ascii_lowercase));
                finder.find(&folded).is_some()
            }
            None => true,
        };
        let mut keys = Keys::default();
        table.each_row(cancel, |row, bytes| {
            if !keep(bytes) {
                return true;
            }
            if let Some(sort) = sort {
                keys.push(field_at(trim_cr(bytes), delimiter, sort.column).as_deref().unwrap_or_default());
            }
            rows.push(row as u32);
            true
        })?;
        let Some(sort) = sort else {
            rows.shrink_to_fit();
            return Ok(Order { rows });
        };
        if keys.missing > 0 {
            // The column turned out to be text after some numbers: read the text of those first rows again.
            let mut head = Keys { numeric: false, seen_any: true, ..Keys::default() };
            let wanted = keys.missing;
            table.each_row(cancel, |_, bytes| {
                if keep(bytes) {
                    head.push(field_at(trim_cr(bytes), delimiter, sort.column).as_deref().unwrap_or_default());
                }
                head.ends.len() < wanted
            })?;
            keys.prepend(head);
        }
        keys.sort(&mut rows, sort.descending);
        rows.shrink_to_fit();
        Ok(Order { rows })
    }
}

/// 12 bytes, not 16: a sort of 10M rows holds 120 MB of these for its length.
#[repr(C, packed)]
struct Packed {
    key: u64,
    place: u32,
}

/// A number's bits, flipped so they compare as unsigned integers in the number's order.
fn number_key(n: f64) -> u64 {
    let bits = n.to_bits();
    if bits >> 63 == 1 { !bits } else { bits | 1 << 63 }
}

/// The first 8 bytes of a text, big-endian, zero-padded: comparing two compares the texts' first 8 bytes.
fn prefix_key(text: &[u8]) -> u64 {
    let mut first = [0u8; 8];
    let n = text.len().min(8);
    first[..n].copy_from_slice(&text[..n]);
    u64::from_be_bytes(first)
}

/// The sort keys of the kept rows, in keep order: numbers while every cell parses as one, else text in one arena.
/// Text is kept only once a cell is not a number, so a numeric column holds 8 bytes a row.
#[derive(Default)]
struct Keys {
    text: Vec<u8>,
    /// Where each key's text ends in `text`.
    ends: Vec<u64>,
    numbers: Vec<f64>,
    numeric: bool,
    seen_any: bool,
    /// How many first keys have no text: the numbers seen before the column turned out to be text.
    missing: usize,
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
                        self.missing = self.numbers.len();
                        self.numbers = Vec::new();
                    }
                }
            }
        }
        if !self.numeric {
            self.text.extend(trimmed.iter().map(u8::to_ascii_lowercase));
            self.ends.push(self.text.len() as u64);
        }
    }

    /// Puts `head`, the text keys of the first `missing` rows, before these.
    fn prepend(&mut self, head: Keys) {
        let shift = head.text.len() as u64;
        let mut text = head.text;
        text.extend_from_slice(&self.text);
        let mut ends = head.ends;
        ends.extend(self.ends.iter().map(|e| e + shift));
        (self.text, self.ends, self.missing) = (text, ends, 0);
    }

    fn text_of(&self, i: usize) -> &[u8] {
        let start = if i == 0 { 0 } else { self.ends[i - 1] as usize };
        &self.text[start..self.ends[i] as usize]
    }

    /// Sorts `rows` (kept rows, in keep order, as long as the keys) by key, using up the keys.
    ///
    /// Each key packs into 12 bytes with its place, so most comparisons read one contiguous array and never the keys:
    /// a number as its order-keeping bits, text as its first 8 bytes. An empty cell packs as `u64::MAX`, which no
    /// number and no UTF-8 text reaches, so it sorts last either way. Only text whose first 8 bytes tie reads the
    /// arena. Ties fall back to the place, which keeps file order and makes the unstable sort stable.
    fn sort(mut self, rows: &mut Vec<u32>, descending: bool) {
        let flip = |key: u64| if descending { !key } else { key };
        let mut packed: Vec<Packed> = if self.numeric {
            let numbers = std::mem::take(&mut self.numbers);
            numbers.iter().enumerate().map(|(i, n)| Packed { key: if n.is_nan() { u64::MAX } else { flip(number_key(*n)) }, place: i as u32 }).collect()
        } else {
            (0..self.ends.len())
                .map(|i| {
                    let text = self.text_of(i);
                    Packed { key: if text.is_empty() { u64::MAX } else { flip(prefix_key(text)) }, place: i as u32 }
                })
                .collect()
        };
        let numeric = self.numeric;
        packed.sort_unstable_by(|a, b| {
            let (a_key, a_place, b_key, b_place) = (a.key, a.place, b.key, b.place);
            a_key
                .cmp(&b_key)
                .then_with(|| {
                    if numeric {
                        return Cmp::Equal;
                    }
                    let (x, y) = (self.text_of(a_place as usize), self.text_of(b_place as usize));
                    x.is_empty().cmp(&y.is_empty()).then_with(|| if descending { y.cmp(x) } else { x.cmp(y) })
                })
                .then(a_place.cmp(&b_place))
        });
        drop(self);
        let sorted: Vec<u32> = packed.iter().map(|p| rows[p.place as usize]).collect();
        *rows = sorted;
    }
}
