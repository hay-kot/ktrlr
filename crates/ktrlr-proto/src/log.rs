//! What both the daemon and the app put in their logs.

use std::io::{self, Write};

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

#[cfg(test)]
mod tests {
    use super::*;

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
