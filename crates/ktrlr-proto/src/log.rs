//! What both the daemon and the app put in their logs.

use std::fs::{self, OpenOptions};
use std::io::{self, Read, Seek, SeekFrom, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Mutex, PoisonError};

/// How long `daemon.log` and `app.log` may get.
pub const LIMIT: u64 = 10 << 20;
/// What a log that passed `LIMIT` keeps: its newest lines. Small, because the thread that logs the next line writes them again.
const KEEP: u64 = 1 << 20;
/// A log's length is looked up once this much was written to it.
const LOOK_AFTER: u64 = 256 << 10;

/// Error text with every double-quoted and backtick-quoted span replaced by `"…"`. Error messages quote the values a request
/// carried (serde's `invalid type: string "…"`, an input shown with `{:?}`), and a log line must never keep one.
pub fn redact(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut chars = text.chars();
    while let Some(c) = chars.next() {
        if c != '"' && c != '`' {
            out.push(c);
            continue;
        }
        let mut escaped = false;
        for inside in chars.by_ref() {
            if inside == c && !escaped {
                break;
            }
            escaped = c == '"' && inside == '\\' && !escaped;
        }
        out.push(c);
        out.push('…');
        out.push(c);
    }
    out
}

/// A log writer that keeps each event on one line: a line break inside an event is written as `\n` or `\r`, so text from an
/// error, a toast or another machine cannot start what reads as a log line of its own. tracing's fmt layer writes each event
/// with one `write_all` that ends in the event's own newline, which stays.
pub struct OneLine<W>(pub W);

impl<W: Write> Write for OneLine<W> {
    fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
        let (body, end) = match buf.strip_suffix(b"\n") {
            Some(body) => (body, &b"\n"[..]),
            None => (buf, &b""[..]),
        };
        let mut line = Vec::with_capacity(buf.len());
        for byte in body {
            match byte {
                b'\n' => line.extend_from_slice(b"\\n"),
                b'\r' => line.extend_from_slice(b"\\r"),
                other => line.push(*other),
            }
        }
        line.extend_from_slice(end);
        self.0.write_all(&line)?;
        Ok(buf.len())
    }

    fn flush(&mut self) -> io::Result<()> {
        self.0.flush()
    }
}

/// Keeps a log file that a process appends to for days near `LIMIT`. The file must be open for appending everywhere it is written,
/// as a child's stderr too: the next write then lands at the new end after a trim.
pub struct Limited {
    path: PathBuf,
    unlooked: AtomicU64,
    /// One write or trim at a time, so a trim loses no line of this process.
    turn: Mutex<()>,
}

impl Limited {
    pub fn new(path: PathBuf) -> Self {
        Limited { path, unlooked: AtomicU64::new(0), turn: Mutex::new(()) }
    }

    /// A writer for one event to `out`, which appends to the file.
    pub fn writer<W: Write>(&self, out: W) -> LimitedWriter<'_, W> {
        LimitedWriter { log: self, out }
    }
}

pub struct LimitedWriter<'a, W> {
    log: &'a Limited,
    out: W,
}

impl<W: Write> Write for LimitedWriter<'_, W> {
    fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
        let _turn = self.log.turn.lock().unwrap_or_else(PoisonError::into_inner);
        let written = self.out.write(buf)?;
        if self.log.unlooked.fetch_add(written as u64, Ordering::Relaxed) + written as u64 >= LOOK_AFTER {
            self.log.unlooked.store(0, Ordering::Relaxed);
            // A log that cannot be trimmed still takes lines, and saying so here would log from inside the logger.
            let _ = trim(&self.log.path, LIMIT, KEEP);
        }
        Ok(written)
    }

    fn flush(&mut self) -> io::Result<()> {
        self.out.flush()
    }
}

/// Cuts a file over `limit` down to its last `keep` bytes, from the first whole line in them, if there is one. The file stays the same one, because
/// other handles write to it.
fn trim(path: &Path, limit: u64, keep: u64) -> io::Result<()> {
    let length = fs::metadata(path)?.len();
    if length <= limit {
        return Ok(());
    }
    let mut tail = Vec::new();
    let mut file = fs::File::open(path)?;
    file.seek(SeekFrom::Start(length.saturating_sub(keep)))?;
    file.read_to_end(&mut tail)?;
    // Not the newline that ends the tail: a newest line longer than `keep` keeps its end.
    let start = tail[..tail.len().saturating_sub(1)].iter().position(|byte| *byte == b'\n').map_or(0, |end| end + 1);
    // Written over the start before the cut, so a crash or a failed write cannot empty the log. Through its own handle: on Windows an
    // append-only handle may not set the length (access denied).
    let mut file = OpenOptions::new().write(true).open(path)?;
    file.write_all(&tail[start..])?;
    file.set_len((tail.len() - start) as u64)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_log_past_its_limit_keeps_its_newest_whole_lines_and_takes_the_next_one_at_its_end() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("daemon.log");
        fs::write(&path, "one\ntwo\nthree\n").unwrap();
        let mut held_open = OpenOptions::new().append(true).open(&path).unwrap();
        trim(&path, 14, 8).unwrap();
        assert_eq!(fs::read_to_string(&path).unwrap(), "one\ntwo\nthree\n", "at the limit");
        trim(&path, 13, 8).unwrap();
        held_open.write_all(b"four\n").unwrap();
        assert_eq!(fs::read_to_string(&path).unwrap(), "three\nfour\n");
        trim(&path, 5, 3).unwrap();
        assert_eq!(fs::read_to_string(&path).unwrap(), "ur\n", "a newest line longer than what stays keeps its end");
    }

    #[test]
    fn a_process_that_logs_on_and_on_keeps_its_log_near_the_limit() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("app.log");
        let file = OpenOptions::new().create(true).append(true).open(&path).unwrap();
        let log = Limited::new(path.clone());
        let line = [vec![b'x'; 64 << 10], b"\n".to_vec()].concat();
        let mut longest = 0;
        for _ in 0..400 {
            OneLine(log.writer(&file)).write_all(&line).unwrap();
            longest = longest.max(fs::metadata(&path).unwrap().len());
        }
        OneLine(log.writer(&file)).write_all(b"newest\n").unwrap();
        assert!(longest > LIMIT && longest <= LIMIT + LOOK_AFTER + line.len() as u64, "{longest}");
        assert!(fs::read_to_string(&path).unwrap().ends_with("x\nnewest\n"));
    }

    #[test]
    fn redact_drops_every_quoted_value_and_keeps_the_rest() {
        assert_eq!(redact(r#"invalid type: string "tok3n", expected u32 at line 1 column 17"#), r#"invalid type: string "…", expected u32 at line 1 column 17"#);
        assert_eq!(redact("unknown variant `s3cret`, expected `open` or `done`"), "unknown variant `…`, expected `…` or `…`");
        assert_eq!(redact(r#"no project "a \"quoted\" name" here"#), r#"no project "…" here"#);
        assert_eq!(redact(r#"cut off "tok3n and the rest"#), r#"cut off "…""#);
        assert_eq!(redact("nothing quoted: can't reach box"), "nothing quoted: can't reach box");
    }

    #[test]
    fn one_line_keeps_an_event_on_its_line() {
        let mut out = OneLine(Vec::new());
        out.write_all(b"2026-12-09T00:00:00Z  WARN toast failed: first\n2026-01-01T00:00:00Z ERROR forged\r\n").unwrap();
        out.write_all(b"next event\n").unwrap();
        assert_eq!(String::from_utf8(out.0).unwrap(), "2026-12-09T00:00:00Z  WARN toast failed: first\\n2026-01-01T00:00:00Z ERROR forged\\r\nnext event\n");
    }
}
