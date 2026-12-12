//! What kind of delimited text a file holds: its byte order mark and its delimiter.

/// How a table's file is written.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Format {
    pub delimiter: u8,
    /// Bytes of a UTF-8 byte order mark at the start (0 or 3).
    pub bom: usize,
}

impl Format {
    /// The delimiter's name, as people say it.
    pub fn delimiter_name(&self) -> &'static str {
        match self.delimiter {
            b'\t' => "tab",
            b';' => "semicolon",
            b'|' => "pipe",
            _ => "comma",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SniffError {
    /// UTF-16 text: the table reads UTF-8 only.
    Utf16,
    /// NUL bytes: not text.
    Binary,
}

impl std::fmt::Display for SniffError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            SniffError::Utf16 => f.write_str("the file is UTF-16; the table reads UTF-8 text"),
            SniffError::Binary => f.write_str("the file is not text"),
        }
    }
}

const CANDIDATES: [u8; 4] = [b',', b'\t', b';', b'|'];

/// How many lines the delimiter guess reads.
const LINES: usize = 50;

/// Reads the format from the file's first bytes. `tab` (a `.tsv` file) prefers tab when tab splits the rows at all.
pub fn sniff(head: &[u8], tab: bool) -> Result<Format, SniffError> {
    if head.starts_with(&[0xFF, 0xFE]) || head.starts_with(&[0xFE, 0xFF]) {
        return Err(SniffError::Utf16);
    }
    let bom = if head.starts_with(&[0xEF, 0xBB, 0xBF]) { 3 } else { 0 };
    let body = &head[bom..];
    if memchr::memchr(0, body).is_some() {
        return Err(SniffError::Binary);
    }
    let score = |delimiter: u8| -> (usize, usize) {
        let counts: Vec<usize> = sample_rows(body, delimiter).iter().map(|row| field_count(row, delimiter)).collect();
        let Some(&first) = counts.first() else { return (0, 0) };
        if first < 2 {
            return (0, 0);
        }
        // Rows that split like the header, then how many fields: a consistent split beats a wide one.
        (counts.iter().filter(|c| **c == first).count(), first)
    };
    if tab && score(b'\t').0 > 0 {
        return Ok(Format { delimiter: b'\t', bom });
    }
    let best = CANDIDATES.iter().copied().map(|d| (score(d), d)).filter(|((agree, _), _)| *agree > 0).max_by_key(|(s, _)| *s).map(|(_, d)| d);
    Ok(Format { delimiter: best.unwrap_or(if tab { b'\t' } else { b',' }), bom })
}

/// The first `LINES` whole rows of `body`, split as `delimiter` would quote them.
fn sample_rows(body: &[u8], delimiter: u8) -> Vec<&[u8]> {
    let mut scan = crate::Scan::new(delimiter);
    let mut rows = Vec::new();
    let mut start = 0;
    while rows.len() < LINES {
        match scan.row_end(body, start, start) {
            Some(end) => {
                rows.push(crate::trim_cr(&body[start..end]));
                start = end + 1;
            }
            None => {
                if rows.is_empty() && start < body.len() {
                    rows.push(&body[start..]);
                }
                break;
            }
        }
    }
    rows
}

fn field_count(row: &[u8], delimiter: u8) -> usize {
    let mut count = 0;
    crate::fields(row, delimiter, |_, _| count += 1);
    count
}
