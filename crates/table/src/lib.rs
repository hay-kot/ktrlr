//! A delimited text table (CSV, TSV) read where it lies. `Table::open` sniffs the format, reads the header, samples
//! column widths and indexes the first rows; `Table::index` (run on a thread of its own) indexes the rest. The index is
//! sparse: the byte offset of every `STRIDE`th row start, so ten million rows take about 1.25 MB. A window of rows is
//! one positioned read from the checkpoint before it and a parse forward.
//!
//! The file is read with positioned reads, never mapped: a file truncated under a mapping kills the process with
//! SIGBUS, and the files here are edited by agents and people while they are open.
//!
//! Rows are numbered from 0 after the header. Quoting follows RFC 4180: a field that starts with `"` runs to the
//! matching `"`, `""` inside it is one quote, and newlines inside it are part of the field. Malformed quoting is read
//! leniently, never refused.

mod order;
mod parse;
mod sniff;

use std::fs::File;
use std::io;
use std::ops::Range;
use std::path::Path;
use std::sync::RwLock;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};

pub use order::{Order, Sort};
pub use parse::{MAX_ROW, Scan, field_at, fields, fields_while};
pub use sniff::{Format, SniffError, sniff};

/// One checkpoint per this many rows. Smaller makes a window cheaper to reach and the index bigger.
pub const STRIDE: u64 = 64;

/// How much of the file `open` reads to sniff and sample.
const HEAD: usize = 256 * 1024;

/// How many rows `open` samples for column widths.
const SAMPLE_ROWS: usize = 1000;

/// A column is never sampled wider than this many characters.
pub const MAX_WIDTH: u16 = 80;

/// The chunk the background index reads at a time.
const CHUNK: usize = 1024 * 1024;

#[derive(Debug)]
pub enum Error {
    Io(io::Error),
    Sniff(SniffError),
    /// The index or order was stopped before it finished.
    Cancelled,
    /// A view numbers its rows in 32 bits: the table has more rows than that.
    TooManyRows(u64),
}

impl std::fmt::Display for Error {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Error::Io(e) => write!(f, "{e}"),
            Error::Sniff(e) => write!(f, "{e}"),
            Error::Cancelled => f.write_str("cancelled"),
            Error::TooManyRows(rows) => write!(f, "sort and filter take at most {} rows; this table has {rows}", u32::MAX),
        }
    }
}

impl std::error::Error for Error {}

impl From<io::Error> for Error {
    fn from(e: io::Error) -> Error {
        Error::Io(e)
    }
}

/// A row of a window: its number and the asked cells.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Row {
    pub row: u64,
    pub cells: Vec<String>,
    /// The cells cut at the cell limit, by their place in `cells`.
    pub cut: Vec<usize>,
}

/// How far the index got.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Progress {
    /// Rows after the header indexed so far.
    pub rows: u64,
    /// Bytes of the file scanned so far.
    pub bytes: u64,
    /// The whole file is indexed: `rows` is the table's length.
    pub complete: bool,
}

struct Index {
    /// The byte offset of file row `i * STRIDE` (file row 0 is the header).
    checkpoints: Vec<u64>,
    /// File rows whose start is known.
    rows: u64,
    /// Where the scan stopped: always at a row start, outside quotes.
    scanned: u64,
    complete: bool,
}

impl Index {
    fn note_row_start(&mut self, at: u64) {
        if self.rows % STRIDE == 0 {
            self.checkpoints.push(at);
        }
        self.rows += 1;
    }
}

/// A table open for reading.
pub struct Table {
    file: File,
    size: u64,
    format: Format,
    header: Vec<String>,
    widths: Vec<u16>,
    index: RwLock<Index>,
    /// Bytes the background index has scanned, readable without the lock.
    scanned: AtomicU64,
}

impl Table {
    /// Opens the file at `path`: sniffs it (`tab` prefers a tab delimiter, for `.tsv`), reads the header, samples
    /// widths and indexes the rows within the first `HEAD` bytes, so the first screen can be read at once.
    pub fn open(path: &Path, tab: bool) -> Result<Table, Error> {
        Table::open_reading(path, tab, HEAD)
    }

    fn open_reading(path: &Path, tab: bool, head_bytes: usize) -> Result<Table, Error> {
        let file = File::open(path)?;
        let mut size = file.metadata()?.len();
        // The head holds the whole header row, up to the longest row there is (`MAX_ROW`).
        let mut want = head_bytes.min(size as usize);
        let mut format = None;
        let (head, read) = loop {
            let mut head = vec![0; want];
            let read = read_at(&file, &mut head, 0)?;
            head.truncate(read);
            if read < want {
                // The file shrank since its size was read: what was read is all of it.
                size = read as u64;
            }
            let found = *format.get_or_insert(sniff(&head, tab).map_err(Error::Sniff)?);
            let at = found.bom.min(head.len());
            if read as u64 >= size || want >= at + MAX_ROW || Scan::new(found.delimiter).row_end(&head, at, at).is_some() {
                break (head, read);
            }
            want = (want.max(1) * 2).min(size as usize).min(at + MAX_ROW);
        };
        let format = format.expect("sniffed in the loop");
        let start = format.bom as u64;
        let mut index = Index { checkpoints: Vec::new(), rows: 0, scanned: start, complete: false };
        let body = &head[format.bom..];
        let mut header = Vec::new();
        let mut columns: Vec<Vec<u16>> = Vec::new();
        let at_eof = read as u64 == size;
        let mut scan = Scan::new(format.delimiter);
        let mut row_start = 0usize;
        let mut sampled = 0usize;
        // Rows wholly inside the head; a last row cut by the head's end waits for the background index.
        loop {
            let Some(end) = scan.row_end(body, row_start, row_start) else {
                if at_eof && row_start < body.len() {
                    index.note_row_start(start + row_start as u64);
                    sample_row(&body[row_start..], format.delimiter, &mut header, &mut columns, &mut sampled);
                    row_start = body.len();
                }
                break;
            };
            index.note_row_start(start + row_start as u64);
            sample_row(&body[row_start..end], format.delimiter, &mut header, &mut columns, &mut sampled);
            row_start = end + 1;
        }
        index.scanned = start + row_start as u64;
        index.complete = at_eof;
        let widths = widths_of(&header, &columns);
        let scanned = AtomicU64::new(index.scanned);
        Ok(Table { file, size, format, header, widths, index: RwLock::new(index), scanned })
    }

    pub fn format(&self) -> Format {
        self.format
    }

    pub fn size(&self) -> u64 {
        self.size
    }

    pub fn header(&self) -> &[String] {
        &self.header
    }

    /// Sampled widths in characters, one per column: the header's columns and any more the sample found.
    pub fn widths(&self) -> &[u16] {
        &self.widths
    }

    pub fn columns(&self) -> usize {
        self.widths.len()
    }

    pub fn progress(&self) -> Progress {
        let index = self.index.read().unwrap();
        Progress { rows: index.rows.saturating_sub(1), bytes: self.scanned.load(Ordering::Relaxed), complete: index.complete }
    }

    /// Bytes the index holds in memory.
    pub fn index_bytes(&self) -> usize {
        self.index.read().unwrap().checkpoints.capacity() * std::mem::size_of::<u64>()
    }

    /// Indexes the rest of the file. Run it on its own thread; `cancel` stops it between chunks. Windows can be read
    /// while it runs, up to the rows indexed so far.
    pub fn index(&self, cancel: &AtomicBool) -> Result<Progress, Error> {
        self.index_in_chunks(cancel, CHUNK)
    }

    fn index_in_chunks(&self, cancel: &AtomicBool, chunk: usize) -> Result<Progress, Error> {
        let (mut at, complete) = {
            let index = self.index.read().unwrap();
            (index.scanned, index.complete)
        };
        if complete {
            return Ok(self.progress());
        }
        let mut buf = vec![0u8; chunk];
        let mut scan = Scan::new(self.format.delimiter);
        // Bytes of a row that started in an earlier chunk and has not ended yet sit in `buf[..carry]`.
        let mut carry = 0usize;
        let mut pending: Vec<u64> = Vec::with_capacity(4096);
        loop {
            if cancel.load(Ordering::Relaxed) {
                return Err(Error::Cancelled);
            }
            let read = read_at(&self.file, &mut buf[carry..], at + carry as u64)?;
            let len = carry + read;
            let eof = read == 0 || at + len as u64 >= self.size;
            let mut row_start = 0usize;
            // `scan` keeps the quote state of the carried bytes, so they are scanned once.
            let mut from = carry;
            while let Some(end) = scan.row_end(&buf[..len], row_start, from) {
                pending.push(at + row_start as u64);
                row_start = end + 1;
                from = row_start;
            }
            if eof {
                if row_start < len {
                    pending.push(at + row_start as u64);
                }
                let mut index = self.index.write().unwrap();
                for start in pending.drain(..) {
                    index.note_row_start(start);
                }
                index.scanned = self.size;
                index.complete = true;
                index.checkpoints.shrink_to_fit();
                self.scanned.store(self.size, Ordering::Relaxed);
                break;
            }
            {
                let mut index = self.index.write().unwrap();
                for start in pending.drain(..) {
                    index.note_row_start(start);
                }
                index.scanned = at + row_start as u64;
            }
            self.scanned.store(at + row_start as u64, Ordering::Relaxed);
            if row_start == 0 && len == buf.len() {
                // One row longer than the buffer: grow it rather than lose the row.
                buf.resize(buf.len() * 2, 0);
                carry = len;
                continue;
            }
            buf.copy_within(row_start..len, 0);
            carry = len - row_start;
            at += row_start as u64;
        }
        Ok(self.progress())
    }

    /// Rows `from..from + count` (capped at the rows indexed so far), each with the cells of `columns` and every cell
    /// cut to `limit` characters.
    pub fn rows(&self, from: u64, count: usize, columns: Range<usize>, limit: usize) -> Result<Vec<Row>, Error> {
        let (start, skip, available) = {
            let index = self.index.read().unwrap();
            let data_rows = index.rows.saturating_sub(1);
            if from >= data_rows || count == 0 {
                return Ok(Vec::new());
            }
            let file_row = from + 1;
            let checkpoint = file_row / STRIDE;
            (index.checkpoints[checkpoint as usize], file_row - checkpoint * STRIDE, (data_rows - from).min(count as u64) as usize)
        };
        let mut reader = RowReader::new(&self.file, start, self.size, self.format.delimiter);
        for _ in 0..skip {
            reader.skip()?;
        }
        let mut rows = Vec::with_capacity(available);
        for i in 0..available {
            let Some(bytes) = reader.next()? else { break };
            rows.push(window_of(from + i as u64, bytes, self.format.delimiter, &columns, limit));
        }
        Ok(rows)
    }

    /// The rows named in `wanted` (data row numbers, in any order), in that order. For a sorted or filtered view.
    /// Rows past the index so far are left out. Rows between wanted ones are skipped, never built.
    pub fn rows_at(&self, wanted: &[u64], columns: Range<usize>, limit: usize) -> Result<Vec<Row>, Error> {
        // The checkpoints the wanted rows need, copied out so no lock is held while reading.
        let (data_rows, checkpoint_at) = {
            let index = self.index.read().unwrap();
            let rows = index.rows.saturating_sub(1);
            let at: std::collections::HashMap<u64, u64> = wanted.iter().filter(|w| **w < rows).map(|w| (w + 1) / STRIDE).map(|c| (c, index.checkpoints[c as usize])).collect();
            (rows, at)
        };
        let mut order: Vec<usize> = (0..wanted.len()).filter(|i| wanted[*i] < data_rows).collect();
        order.sort_unstable_by_key(|i| wanted[*i]);
        let mut found: Vec<Option<Row>> = vec![None; wanted.len()];
        let mut reader: Option<RowReader> = None;
        // The data row the reader reads next.
        let mut next = 0u64;
        for i in order {
            let row = wanted[i];
            let near = reader.is_some() && row >= next && row - next < STRIDE * 2;
            if !near {
                let file_row = row + 1;
                let checkpoint = file_row / STRIDE;
                let mut fresh = RowReader::new(&self.file, checkpoint_at[&checkpoint], self.size, self.format.delimiter);
                for _ in 0..file_row - checkpoint * STRIDE {
                    fresh.skip()?;
                }
                reader = Some(fresh);
                next = row;
            }
            let reader = reader.as_mut().expect("set above");
            while next < row {
                reader.skip()?;
                next += 1;
            }
            let Some(bytes) = reader.next()? else { break };
            found[i] = Some(window_of(row, bytes, self.format.delimiter, &columns, limit));
            next = row + 1;
        }
        Ok(found.into_iter().flatten().collect())
    }

    /// Calls `each` with every data row's number and bytes (without its newline), from the start, once the index is
    /// complete or as far as it reached. Stops early when `each` returns false or `cancel` is set.
    pub fn each_row(&self, cancel: &AtomicBool, mut each: impl FnMut(u64, &[u8]) -> bool) -> Result<(), Error> {
        let (start, rows) = {
            let index = self.index.read().unwrap();
            (index.checkpoints.first().copied().unwrap_or(self.size), index.rows.saturating_sub(1))
        };
        let mut reader = RowReader::new(&self.file, start, self.size, self.format.delimiter);
        if rows == 0 {
            return Ok(());
        }
        reader.skip()?;
        for row in 0..rows {
            if row % 4096 == 0 && cancel.load(Ordering::Relaxed) {
                return Err(Error::Cancelled);
            }
            let Some(bytes) = reader.next()? else { break };
            if !each(row, bytes) {
                break;
            }
        }
        Ok(())
    }
}

fn sample_row(row: &[u8], delimiter: u8, header: &mut Vec<String>, columns: &mut Vec<Vec<u16>>, sampled: &mut usize) {
    let row = trim_cr(row);
    if header.is_empty() && *sampled == 0 {
        fields(row, delimiter, |_, field| header.push(String::from_utf8_lossy(&field).into_owned()));
        *sampled = 1;
        return;
    }
    if *sampled > SAMPLE_ROWS {
        return;
    }
    *sampled += 1;
    fields(row, delimiter, |i, field| {
        if columns.len() <= i {
            columns.resize_with(i + 1, Vec::new);
        }
        columns[i].push(display_width(&field));
    });
}

/// A cell's shown width in characters: its longest line, at most `MAX_WIDTH`.
fn display_width(field: &[u8]) -> u16 {
    let text = String::from_utf8_lossy(field);
    text.lines().map(|l| l.chars().count()).max().unwrap_or(0).min(MAX_WIDTH as usize) as u16
}

/// Each column's width: the 90th percentile of its sampled cells, at least its header's, at least 3.
fn widths_of(header: &[String], columns: &[Vec<u16>]) -> Vec<u16> {
    let count = header.len().max(columns.len());
    (0..count)
        .map(|i| {
            let head = header.get(i).map_or(0, |h| display_width(h.as_bytes()));
            let body = columns.get(i).map_or(0, |cells| {
                let mut sorted = cells.clone();
                sorted.sort_unstable();
                sorted.get((sorted.len() * 9).div_ceil(10).saturating_sub(1)).copied().unwrap_or(0)
            });
            head.max(body).max(3)
        })
        .collect()
}

fn trim_cr(row: &[u8]) -> &[u8] {
    row.strip_suffix(b"\r").unwrap_or(row)
}

fn window_of(row: u64, bytes: &[u8], delimiter: u8, columns: &Range<usize>, limit: usize) -> Row {
    let mut cells = Vec::with_capacity(columns.len().min(64));
    let mut cut = Vec::new();
    fields(trim_cr(bytes), delimiter, |i, field| {
        if columns.contains(&i) {
            let (text, was_cut) = cell_text(&field, limit);
            if was_cut {
                cut.push(cells.len());
            }
            cells.push(text);
        }
    });
    Row { row, cells, cut }
}

/// A cell as text, cut to `limit` characters.
fn cell_text(field: &[u8], limit: usize) -> (String, bool) {
    // A character is at most 4 bytes: decode no more than the limit can show.
    let field = &field[..field.len().min(limit.saturating_mul(4).saturating_add(4))];
    let text = String::from_utf8_lossy(field);
    match text.char_indices().nth(limit) {
        Some((at, _)) => (text[..at].to_owned(), true),
        None => (text.into_owned(), false),
    }
}

/// Reads rows one after another from a byte offset, refilling its buffer as needed.
struct RowReader<'a> {
    file: &'a File,
    delimiter: u8,
    size: u64,
    /// The file offset of `buf[0]`.
    at: u64,
    buf: Vec<u8>,
    len: usize,
    pos: usize,
}

const READ: usize = 64 * 1024;

impl<'a> RowReader<'a> {
    fn new(file: &'a File, at: u64, size: u64, delimiter: u8) -> RowReader<'a> {
        RowReader { file, delimiter, size, at, buf: vec![0; READ], len: 0, pos: 0 }
    }

    /// The next row's bytes without its newline, or None at the end of the file.
    fn next(&mut self) -> io::Result<Option<&[u8]>> {
        let Some((start, end, next)) = self.find()? else { return Ok(None) };
        self.pos = next;
        Ok(Some(&self.buf[start..end]))
    }

    fn skip(&mut self) -> io::Result<()> {
        if let Some((_, _, next)) = self.find()? {
            self.pos = next;
        }
        Ok(())
    }

    /// The bounds of the row at `pos` in `buf` and where the one after starts, reading more of the file as needed.
    fn find(&mut self) -> io::Result<Option<(usize, usize, usize)>> {
        let mut scan = Scan::new(self.delimiter);
        let mut from = self.pos;
        loop {
            if let Some(end) = scan.row_end(&self.buf[..self.len], self.pos, from) {
                return Ok(Some((self.pos, end, end + 1)));
            }
            let eof = self.at + self.len as u64 >= self.size;
            if eof {
                if self.pos < self.len {
                    let row = (self.pos, self.len, self.len);
                    return Ok(Some(row));
                }
                return Ok(None);
            }
            from = self.len;
            // Keep the unfinished row, drop what was read before it.
            if self.pos > 0 {
                self.buf.copy_within(self.pos..self.len, 0);
                self.at += self.pos as u64;
                self.len -= self.pos;
                from -= self.pos;
                self.pos = 0;
            }
            if self.len == self.buf.len() {
                self.buf.resize(self.buf.len() * 2, 0);
            }
            let read = read_at(self.file, &mut self.buf[self.len..], self.at + self.len as u64)?;
            if read == 0 {
                // The file shrank under us: what is left is the last row.
                self.size = self.at + self.len as u64;
            }
            self.len += read;
        }
    }
}

/// Fills `buf` from `offset` as far as the file goes; answers the bytes read.
fn read_at(file: &File, buf: &mut [u8], offset: u64) -> io::Result<usize> {
    let mut done = 0;
    while done < buf.len() {
        let read = positioned_read(file, &mut buf[done..], offset + done as u64)?;
        if read == 0 {
            break;
        }
        done += read;
    }
    Ok(done)
}

#[cfg(unix)]
fn positioned_read(file: &File, buf: &mut [u8], offset: u64) -> io::Result<usize> {
    std::os::unix::fs::FileExt::read_at(file, buf, offset)
}

#[cfg(windows)]
fn positioned_read(file: &File, buf: &mut [u8], offset: u64) -> io::Result<usize> {
    std::os::windows::fs::FileExt::seek_read(file, buf, offset)
}

#[cfg(test)]
mod tests;
