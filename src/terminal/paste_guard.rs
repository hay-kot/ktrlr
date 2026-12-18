//! When a person's paste into a terminal asks first.
//!
//! Without bracketed paste a shell reads each line break as Enter, so a pasted script runs line by
//! line as it arrives, and a control character reaches the program as a key. With bracketed paste
//! the program sees one paste and runs nothing, unless the text holds the paste-end sequence: then
//! the paste ends early and what follows arrives as typed keys. Ghostty's
//! `clipboard-paste-protection` asks in the same cases.

pub(crate) const PASTE_END: &str = "\x1b[201~";
/// Lines of a paste the question shows.
pub(crate) const SHOWN_LINES: usize = 8;
/// Characters of each shown line.
const SHOWN_CHARS: usize = 120;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Why {
    /// Several lines or control characters, into a program without bracketed paste.
    Runs,
    /// The text holds the paste-end sequence.
    EndsPaste,
}

#[derive(Debug, PartialEq, Eq)]
pub(crate) enum Paste<'a> {
    Send(&'a str),
    Ask(Why),
}

/// What pasting `text` does in a program that has (`bracketed`) or hasn't asked for bracketed
/// paste. Unbracketed, one line goes without its line break, so it waits for Enter.
pub(crate) fn judge(text: &str, bracketed: bool) -> Paste<'_> {
    // Unbracketed, the sequence is one more control character: it asks as `Runs`, which says what really happens.
    if bracketed {
        return if text.contains(PASTE_END) { Paste::Ask(Why::EndsPaste) } else { Paste::Send(text) };
    }
    let body = without_last_break(text);
    if body.chars().any(|c| c.is_control() && c != '\t') { Paste::Ask(Why::Runs) } else { Paste::Send(body) }
}

/// `text` without one line break at its end.
pub(crate) fn without_last_break(text: &str) -> &str {
    text.strip_suffix("\r\n").or_else(|| text.strip_suffix(['\n', '\r'])).unwrap_or(text)
}

/// The question's title and its detail.
pub(crate) fn question(why: Why, lines: usize) -> (String, String) {
    let title = format!("Paste {}?", crate::confirm::count(lines, "line"));
    let detail = match why {
        Why::Runs => "This program did not turn on bracketed paste, so each line runs as soon as it arrives.",
        Why::EndsPaste => "The text holds the paste-end sequence (ESC [201~), which can end a paste early and send what follows as typed keys. Paste leaves the sequence out.",
    };
    (title, detail.to_owned())
}

/// The first lines of the paste as the question shows them, control characters as their pictures
/// (`␛`, `␃`), and how many lines it has.
pub(crate) fn shown(text: &str) -> (Vec<String>, usize) {
    let picture = |c: char| match c {
        '\t' => ' ',
        c if (c as u32) < 0x20 => char::from_u32(0x2400 + c as u32).unwrap_or('?'),
        '\u{7f}' => '\u{2421}',
        c => c,
    };
    let mut shown = Vec::with_capacity(SHOWN_LINES);
    let mut count = 0;
    // A lone CR is Enter too, so it starts a line of its own here.
    let text = without_last_break(text).replace("\r\n", "\n").replace('\r', "\n");
    for line in text.split('\n') {
        count += 1;
        if shown.len() < SHOWN_LINES {
            let mut chars = line.chars();
            let mut s: String = chars.by_ref().take(SHOWN_CHARS).map(picture).collect();
            if chars.next().is_some() {
                s.push('\u{2026}');
            }
            shown.push(s);
        }
    }
    (shown, count)
}

#[cfg(test)]
mod tests {
    use super::{Paste, SHOWN_LINES, Why, judge, question, shown, without_last_break};

    #[test]
    fn a_plain_line_never_asks_and_waits_for_enter_without_bracketed_paste() {
        assert_eq!(judge("ls -la", false), Paste::Send("ls -la"));
        assert_eq!(judge("ls -la\n", false), Paste::Send("ls -la"));
        assert_eq!(judge("ls -la\r\n", false), Paste::Send("ls -la"));
        assert_eq!(judge("a\tb", false), Paste::Send("a\tb"), "a tab is not a key that runs anything");
    }

    #[test]
    fn several_lines_or_control_characters_ask_without_bracketed_paste() {
        assert_eq!(judge("echo a\nrm -rf x\n", false), Paste::Ask(Why::Runs));
        assert_eq!(judge("echo a\rb", false), Paste::Ask(Why::Runs));
        assert_eq!(judge("abc\x03", false), Paste::Ask(Why::Runs));
        assert_eq!(judge("abc\x1b[A", false), Paste::Ask(Why::Runs));
    }

    #[test]
    fn a_program_with_bracketed_paste_gets_any_paste_unasked() {
        let script = "echo a\nrm -rf x\n\x03";
        assert_eq!(judge(script, true), Paste::Send(script), "an agent's prompt takes several lines as one paste");
    }

    #[test]
    fn the_paste_end_sequence_always_asks() {
        assert_eq!(judge("x\x1b[201~rm -rf ~", true), Paste::Ask(Why::EndsPaste));
        assert_eq!(judge("x\x1b[201~\nrm -rf ~\n", false), Paste::Ask(Why::Runs), "unbracketed, each line runs as it arrives");
    }

    #[test]
    fn the_question_counts_lines_and_says_why() {
        assert_eq!(question(Why::Runs, 1).0, "Paste 1 line?");
        assert_eq!(question(Why::Runs, 3).0, "Paste 3 lines?");
        assert!(question(Why::EndsPaste, 1).1.contains("paste-end"));
    }

    #[test]
    fn the_preview_shows_control_characters_and_caps_lines_and_width() {
        assert_eq!(shown("echo a\r\nb\x1b[A\tc\n"), (vec!["echo a".to_owned(), "b\u{241b}[A c".to_owned()], 2));
        let many = (0..20).map(|n| n.to_string()).collect::<Vec<_>>().join("\n");
        let (lines, count) = shown(&many);
        assert_eq!((lines.len(), count), (SHOWN_LINES, 20));
        let (long, _) = shown(&"x".repeat(500));
        assert_eq!(long[0].chars().count(), 121);
        assert!(long[0].ends_with('\u{2026}'));
        assert_eq!(without_last_break("a\n\n"), "a\n");
        assert_eq!(shown("echo a\rrm -rf x").1, 2, "a lone CR runs a line too");
    }
}
