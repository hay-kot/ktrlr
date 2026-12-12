//! The two hot loops: finding where a row ends, and splitting a row into fields.

use std::borrow::Cow;

/// Finds row ends across calls, keeping the quote state of bytes it has seen.
#[derive(Debug, Default, Clone, Copy)]
pub struct Scan {
    quoted: bool,
}

impl Scan {
    /// The index of the newline that ends the row going on at `from` in `buf`, or None when `buf` ends first; then
    /// the scan remembers whether it stopped inside quotes, and the next call goes on from the next unseen byte.
    ///
    /// A quote toggles the state: `""` inside quotes toggles it twice, so it needs no special case.
    #[inline]
    pub fn row_end(&mut self, buf: &[u8], from: usize) -> Option<usize> {
        let mut at = from;
        loop {
            if self.quoted {
                at += memchr::memchr(b'"', &buf[at..])?;
                self.quoted = false;
                at += 1;
                continue;
            }
            let hit = at + memchr::memchr2(b'\n', b'"', &buf[at..])?;
            if buf[hit] == b'\n' {
                return Some(hit);
            }
            self.quoted = true;
            at = hit + 1;
        }
    }
}

/// Calls `each` with the index and text of every field of `row` (a row without its line ending). A quoted field
/// loses its quotes and has `""` turned into `"`; bytes after its closing quote are kept, as most readers do.
pub fn fields<'a>(row: &'a [u8], delimiter: u8, mut each: impl FnMut(usize, Cow<'a, [u8]>)) {
    fields_while(row, delimiter, |i, field| {
        each(i, field);
        true
    });
}

/// The field at `column` of `row`, or None when the row has fewer fields.
pub fn field_at(row: &[u8], delimiter: u8, column: usize) -> Option<Cow<'_, [u8]>> {
    let mut found = None;
    fields_while(row, delimiter, |i, field| {
        if i == column {
            found = Some(field);
            return false;
        }
        true
    });
    found
}

/// As `fields`, stopping when `each` answers false.
pub fn fields_while<'a>(row: &'a [u8], delimiter: u8, mut each: impl FnMut(usize, Cow<'a, [u8]>) -> bool) {
    let mut at = 0;
    let mut index = 0;
    loop {
        if row.get(at) == Some(&b'"') {
            let (field, next) = quoted(row, at + 1, delimiter);
            if !each(index, field) {
                return;
            }
            index += 1;
            match next {
                Some(next) => at = next,
                None => return,
            }
            continue;
        }
        match memchr::memchr(delimiter, &row[at..]) {
            Some(end) => {
                if !each(index, Cow::Borrowed(&row[at..at + end])) {
                    return;
                }
                at += end + 1;
                index += 1;
            }
            None => {
                each(index, Cow::Borrowed(&row[at..]));
                return;
            }
        }
    }
}

/// The quoted field whose text starts at `start`, and where the next field starts (None: it was the last).
fn quoted(row: &[u8], start: usize, delimiter: u8) -> (Cow<'_, [u8]>, Option<usize>) {
    let mut owned: Option<Vec<u8>> = None;
    let mut at = start;
    loop {
        let Some(quote) = memchr::memchr(b'"', &row[at..]).map(|q| at + q) else {
            // No closing quote: the rest of the row is the field.
            return (push(owned, &row[start..], &row[at..]), None);
        };
        if row.get(quote + 1) == Some(&b'"') {
            let mut text = owned.take().unwrap_or_default();
            text.extend_from_slice(&row[at..=quote]);
            owned = Some(text);
            at = quote + 2;
            continue;
        }
        let mut field = push(owned, &row[start..quote], &row[at..quote]);
        // Anything between the closing quote and the delimiter stays in the field.
        let rest = &row[quote + 1..];
        return match memchr::memchr(delimiter, rest) {
            Some(end) => {
                if end > 0 {
                    field.to_mut().extend_from_slice(&rest[..end]);
                }
                (field, Some(quote + 1 + end + 1))
            }
            None => {
                if !rest.is_empty() {
                    field.to_mut().extend_from_slice(rest);
                }
                (field, None)
            }
        };
    }
}

fn push<'a>(owned: Option<Vec<u8>>, whole: &'a [u8], tail: &[u8]) -> Cow<'a, [u8]> {
    match owned {
        None => Cow::Borrowed(whole),
        Some(mut text) => {
            text.extend_from_slice(tail);
            Cow::Owned(text)
        }
    }
}
