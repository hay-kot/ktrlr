//! Terminal input bytes as the keys the demo shell knows. A key can arrive cut in two, so the rest is held for the next input.

const ESCAPE: u8 = 0x1b;
/// Longer than any sequence a keyboard sends: what grows past it is noise.
const LONGEST_SEQUENCE: usize = 32;

#[derive(Debug, PartialEq)]
pub(super) enum Key {
    Char(char),
    Enter,
    Backspace,
    Interrupt,
    EndOfInput,
    ClearLine,
    ClearScreen,
    Up,
    Down,
}

#[derive(Default)]
pub(super) struct Decoder {
    partial: Vec<u8>,
    pasting: bool,
}

impl Decoder {
    pub(super) fn push(&mut self, bytes: &[u8]) -> Vec<Key> {
        self.partial.extend_from_slice(bytes);
        let (mut keys, mut at) = (Vec::new(), 0);
        while at < self.partial.len() {
            let rest = &self.partial[at..];
            let Some(used) = (match rest[0] {
                ESCAPE => escape(rest, &mut self.pasting, &mut keys),
                byte if byte < 0x20 || byte == 0x7f => {
                    keys.extend(control(byte, self.pasting));
                    Some(1)
                }
                _ => character(rest, &mut keys),
            }) else {
                break;
            };
            at += used;
        }
        self.partial.drain(..at);
        keys
    }
}

/// A pasted line break is text, so that a paste never runs a command by itself.
fn control(byte: u8, pasting: bool) -> Option<Key> {
    if pasting {
        return matches!(byte, b'\r' | b'\n' | b'\t').then_some(Key::Char(' '));
    }
    Some(match byte {
        b'\r' | b'\n' => Key::Enter,
        0x03 => Key::Interrupt,
        0x04 => Key::EndOfInput,
        0x08 | 0x7f => Key::Backspace,
        0x0c => Key::ClearScreen,
        0x15 => Key::ClearLine,
        _ => return None,
    })
}

/// How many bytes the sequence at the start of `bytes` takes, or None while it is not all there.
fn escape(bytes: &[u8], pasting: &mut bool, keys: &mut Vec<Key>) -> Option<usize> {
    match *bytes.get(1)? {
        b'[' => {
            let end = bytes[2..].iter().position(|byte| !(0x20..0x40).contains(byte)).map(|at| at + 2);
            let Some(end) = end else { return (bytes.len() > LONGEST_SEQUENCE).then_some(bytes.len()) };
            if !(0x40..0x7f).contains(&bytes[end]) {
                return Some(end);
            }
            match &bytes[2..=end] {
                b"A" => keys.push(Key::Up),
                b"B" => keys.push(Key::Down),
                b"200~" => *pasting = true,
                b"201~" => *pasting = false,
                _ => {}
            }
            Some(end + 1)
        }
        b'O' => {
            match *bytes.get(2)? {
                b'A' => keys.push(Key::Up),
                b'B' => keys.push(Key::Down),
                _ => {}
            }
            Some(3)
        }
        // The Escape key alone: what follows is a key of its own.
        byte if byte < 0x20 => Some(1),
        _ => Some(2),
    }
}

fn character(bytes: &[u8], keys: &mut Vec<Key>) -> Option<usize> {
    let length = match bytes[0] {
        0x00..=0x7f => 1,
        0xc2..=0xdf => 2,
        0xe0..=0xef => 3,
        0xf0..=0xf4 => 4,
        _ => return Some(1),
    };
    let held = &bytes[..bytes.len().min(length)];
    if held[1..].iter().any(|byte| byte & 0xc0 != 0x80) {
        return Some(1);
    }
    if held.len() < length {
        return None;
    }
    let read = std::str::from_utf8(held).ok().and_then(|text| text.chars().next());
    keys.extend(read.filter(|c| !c.is_control()).map(Key::Char));
    Some(length)
}
