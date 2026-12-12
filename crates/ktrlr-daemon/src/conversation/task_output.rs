//! The output of a shell an agent runs in the background, read from the file the agent writes it to.

use std::io::{Read, Seek, SeekFrom};
use std::path::Path;

/// How much of each end of the file is read: the tail for its last lines, the head for an address a server printed
/// when it started and then scrolled past.
const WINDOW: u64 = 64 * 1024;
/// The most lines `Tail::output` keeps.
const LINES: usize = 60;
/// The most addresses answered.
const URLS: usize = 6;

#[derive(Debug, PartialEq, Eq)]
pub(crate) struct Tail {
    pub output: String,
    pub bytes: u64,
    pub truncated: bool,
    pub urls: Vec<String>,
}

pub(crate) fn read(path: &Path) -> std::io::Result<Tail> {
    let mut file = std::fs::File::open(path)?;
    let bytes = file.metadata()?.len();
    let mut head = Vec::new();
    file.by_ref().take(WINDOW).read_to_end(&mut head)?;
    let tail = if bytes > WINDOW {
        let mut tail = Vec::new();
        file.seek(SeekFrom::Start(bytes.saturating_sub(WINDOW).max(WINDOW)))?;
        file.read_to_end(&mut tail)?;
        tail
    } else {
        Vec::new()
    };
    Ok(tail_of(&head, &tail, bytes))
}

fn tail_of(head: &[u8], tail: &[u8], bytes: u64) -> Tail {
    let head = plain(&String::from_utf8_lossy(head));
    let tail = plain(&String::from_utf8_lossy(tail));
    let mut urls = urls(&head);
    for url in self::urls(&tail) {
        if urls.len() < URLS && !urls.contains(&url) {
            urls.push(url);
        }
    }
    let whole = if tail.is_empty() { head } else { tail };
    let lines: Vec<&str> = whole.trim_end_matches('\n').lines().collect();
    let start = lines.len().saturating_sub(LINES);
    Tail { output: lines[start..].join("\n"), bytes, truncated: start > 0 || bytes > WINDOW, urls }
}

/// `text` without terminal escapes, and with each carriage-return rewrite of a line (a progress bar) kept as its last.
fn plain(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut chars = text.chars().peekable();
    while let Some(ch) = chars.next() {
        match ch {
            '\u{1b}' => match chars.next() {
                Some('[') => {
                    while let Some(c) = chars.next() {
                        if ('@'..='~').contains(&c) {
                            break;
                        }
                    }
                }
                Some(']') => {
                    while let Some(c) = chars.next() {
                        if c == '\u{7}' || (c == '\u{1b}' && chars.next_if_eq(&'\\').is_some()) {
                            break;
                        }
                    }
                }
                _ => {}
            },
            '\r' if chars.peek() == Some(&'\n') => {}
            '\r' => out.truncate(out.rfind('\n').map_or(0, |n| n + 1)),
            c if c.is_control() && c != '\n' && c != '\t' => {}
            c => out.push(c),
        }
    }
    out
}

/// The web addresses in `text`, first seen first: `http(s)://...`, and a bare loopback address with a port
/// (`localhost:5173`, `127.0.0.1:8765/docs`) as `http://...`.
pub(crate) fn urls(text: &str) -> Vec<String> {
    let mut found: Vec<String> = Vec::new();
    for word in text.split(|c: char| c.is_whitespace() || matches!(c, '"' | '\'' | '<' | '>' | '(' | ')' | '[' | ']' | '`' | ',')) {
        let word = word.trim_end_matches(['.', ':', ';', '!', '?']);
        let url = if let Some(at) = word.find("http://").or_else(|| word.find("https://")) {
            Some(word[at..].to_owned())
        } else {
            ["localhost:", "127.0.0.1:", "0.0.0.0:", "[::1]:"].iter().find_map(|host| {
                let at = word.find(host)?;
                let port = &word[at + host.len()..];
                (port.starts_with(|c: char| c.is_ascii_digit()) && (at == 0 || word[..at].ends_with('/'))).then(|| format!("http://{}", &word[at..]))
            })
        };
        if let Some(url) = url.filter(|u| u.split("://").nth(1).is_some_and(|rest| !rest.is_empty()))
            && found.len() < URLS
            && !found.contains(&url)
        {
            found.push(url);
        }
    }
    found
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn urls_come_from_schemes_and_bare_loopback_ports_in_order() {
        let text = "Serving on http://127.0.0.1:8765/ (press Ctrl+C)\n  ➜  Local:   http://localhost:5173/\nlistening on localhost:3000.\nsee https://example.com/docs, http://127.0.0.1:8765/\nnot a port: localhost:abc";
        assert_eq!(urls(text), ["http://127.0.0.1:8765/", "http://localhost:5173/", "http://localhost:3000", "https://example.com/docs"]);
    }

    #[test]
    fn plain_drops_escapes_and_keeps_a_rewritten_lines_last_state() {
        assert_eq!(plain("\u{1b}[32mok\u{1b}[0m\r\nbuild 10%\rbuild 100%\n\u{1b}]8;;http://x\u{7}link\u{1b}]8;;\u{7}\n"), "ok\nbuild 100%\nlink\n");
    }

    #[test]
    fn a_long_output_answers_its_last_lines_and_the_address_it_printed_first() {
        let head = "Server at http://localhost:8000/\n".to_owned() + &"line\n".repeat(10);
        let tail: String = (0..100).map(|n| format!("request {n}\n")).collect();
        let read = tail_of(head.as_bytes(), tail.as_bytes(), 200_000);
        assert!(read.truncated);
        assert_eq!(read.output.lines().count(), LINES);
        assert!(read.output.ends_with("request 99"));
        assert_eq!(read.urls, ["http://localhost:8000/"]);
    }

    #[test]
    fn a_short_file_answers_whole() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("b1.output");
        std::fs::write(&path, "tick 1\ntick 2\n").unwrap();
        let read = read(&path).unwrap();
        assert_eq!((read.output.as_str(), read.bytes, read.truncated), ("tick 1\ntick 2", 14, false));
    }
}
