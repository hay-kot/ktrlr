//! The event stream is JSON lines split across DATA frames at arbitrary
//! points. The app and `Watch` share this codec so they decode `seq` and
//! `missed` the same way.

use serde_json::Value;

/// Whole lines out of byte chunks that can end anywhere.
#[derive(Default)]
pub struct LineBuffer {
    pending: Vec<u8>,
}

impl LineBuffer {
    /// The lines the bytes complete. A line that is not JSON comes back as `null`.
    pub fn push(&mut self, bytes: &[u8]) -> Vec<Value> {
        self.pending.extend_from_slice(bytes);
        let mut consumed = 0;
        let mut lines = Vec::new();
        while let Some(end) = self.pending[consumed..].iter().position(|b| *b == b'\n') {
            let mut line = serde_json::from_slice(&self.pending[consumed..consumed + end]).unwrap_or_default();
            crate::startup::in_line(&mut line);
            lines.push(line);
            consumed += end + 1;
        }
        self.pending.drain(..consumed);
        lines
    }
}

/// What a decoded line says (`schema/README.md`, Events).
pub enum Notice<'a> {
    Event {
        seq: Option<u64>,
        kind: &'a str,
        terminal: &'a Value,
        data: &'a Value,
    },
    /// Events were dropped: `terminals` is a fresh snapshot.
    Missed {
        seq: Option<u64>,
        terminals: &'a Value,
    },
}

pub fn notice(line: &Value) -> Option<Notice<'_>> {
    let params = &line["params"];
    let seq = params["seq"].as_u64();
    match line["method"].as_str()? {
        "event" => Some(Notice::Event { seq, kind: params["type"].as_str().unwrap_or_default(), terminal: &params["terminal"], data: &params["data"] }),
        "missed" => Some(Notice::Missed { seq, terminals: &params["terminals"] }),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn lines_survive_arbitrary_frame_boundaries() {
        let text = b"{\"method\":\"event\",\"params\":{\"type\":\"doc\"}}\n{\"method\":\"missed\"}\n";
        for at in 1..text.len() {
            let mut buffer = LineBuffer::default();
            let mut lines = buffer.push(&text[..at]);
            lines.extend(buffer.push(&text[at..]));
            assert_eq!(lines.len(), 2, "split at {at}");
            assert!(buffer.pending.is_empty());
        }
        let mut buffer = LineBuffer::default();
        let lines: Vec<Value> = text.chunks(3).flat_map(|chunk| buffer.push(chunk)).collect();
        assert!(matches!(notice(&lines[0]), Some(Notice::Event { kind: "doc", .. })));
        assert!(matches!(notice(&lines[1]), Some(Notice::Missed { seq: None, .. })));
    }

    #[test]
    fn a_bad_line_is_null_and_says_nothing() {
        let lines = LineBuffer::default().push(b"nope\n{}\n");
        assert_eq!(lines, [Value::Null, serde_json::json!({})]);
        assert!(lines.iter().all(|line| notice(line).is_none()));
    }

    #[test]
    fn a_partial_line_waits() {
        let mut buffer = LineBuffer::default();
        assert!(buffer.push(b"{\"method\":\"mis").is_empty());
        assert_eq!(buffer.push(b"sed\"}\n").len(), 1);
    }
}
