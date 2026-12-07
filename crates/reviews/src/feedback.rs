use std::fmt::Write;

use gitdiff::Side;

use crate::model::{Anchor, CommentKind, Region};

/// A quote longer than this is cut. The agent has the file: the quote only has to identify the lines.
const MAX_QUOTED_LINES: usize = 30;

const SHORT_COMMIT_LENGTH: usize = 8;

/// One comment as the agent reads it.
#[derive(Clone, Debug, Default)]
pub struct FeedbackComment {
    pub kind: CommentKind,
    pub path: String,
    pub start_side: Side,
    pub start_line: u32,
    pub end_side: Side,
    pub end_line: u32,
    pub quote: String,
    pub text: String,
    /// The commit the comment's diff showed. Empty for the working tree.
    pub commit: String,
    /// The diff showed the index.
    pub staged: bool,
    /// A `region` comment's rectangle of an image, in its own pixels.
    pub region: Option<Region>,
    /// A `region` comment's crop, as a path the agent can open. None when the agent runs on another machine.
    pub crop: Option<String>,
    /// Where an `element` comment is in the rendered HTML page.
    pub anchor: Option<Anchor>,
}

/// Formats comments on a session's changes as the text its agent reads, by path and line. Returns "" with no comments.
/// A port of Hive's `DiffFeedback`, so an agent reads the same text from both.
///
/// Control characters are dropped because this text is typed into a terminal: before tmux 3.7, `ESC[201~` in a file or its
/// name ends the bracketed paste, and what follows reaches the agent as typed keys.
///
/// Format:
///
/// ~~~text
/// # Code Review Feedback
///
/// I reviewed the changes in this session and have <n> pieces of feedback:
///
/// ## Overall
/// > <comment on the changes as a whole>
///
/// ## 1. <path> (lines <start>-<end>)
/// ```
/// <quote>
/// ```
/// > <comment>
/// ~~~
pub fn feedback(comments: &[FeedbackComment]) -> String {
    let count = comments.len();
    if count == 0 {
        return String::new();
    }
    let mut out = String::from("# Code Review Feedback\n\n");
    if count == 1 {
        out.push_str("I reviewed the changes in this session and have 1 piece of feedback:\n");
    } else {
        let _ = writeln!(out, "I reviewed the changes in this session and have {count} pieces of feedback:");
    }
    if comments.iter().any(|c| c.start_side == Side::Deletions || c.end_side == Side::Deletions) {
        out.push_str("\nRemoved lines are numbered as in the version the diff started from. Other lines are numbered as in the working tree, unless a comment names another version.\n");
    }

    let (overall, mut rest): (Vec<&FeedbackComment>, Vec<&FeedbackComment>) = comments.iter().partition(|c| c.kind == CommentKind::Review);
    if !overall.is_empty() {
        out.push_str("\n## Overall\n");
        for (i, comment) in overall.iter().enumerate() {
            if i > 0 {
                out.push('\n');
            }
            write_quoted(&mut out, drop_control(&comment.text, true).trim());
        }
    }

    rest.sort_by(|a, b| a.path.cmp(&b.path).then(a.start_line.cmp(&b.start_line)));
    for (i, comment) in rest.iter().enumerate() {
        let (path, commit) = (drop_control(&comment.path, false), drop_control(&comment.commit, false));
        let labeled = FeedbackComment { path: path.clone(), commit, ..(*comment).clone() };
        let _ = writeln!(out, "\n## {}. {path} ({})", i + 1, line_label(&labeled));
        write_fenced_quote(&mut out, &drop_control(&comment.quote, true));
        write_quoted(&mut out, drop_control(&comment.text, true).trim());
    }
    out
}

/// Formats a person's comments on one document as the text its agent reads, in document order. A non-empty `note` and the
/// comments on the document as a whole come first as general feedback. Returns "" with no note and no comments.
/// A port of Hive's document `Feedback`, so an agent reads the same text from both.
///
/// Control characters and ANSI sequences are dropped for the same reason as in [`feedback`].
///
/// Format:
///
/// ~~~text
/// # Document Feedback
///
/// Document: <document>
///
/// I've reviewed this document and have <n> pieces of feedback:
///
/// ## 1. General feedback
/// > <note>
///
/// ## 2. (lines <start>-<end>) Feedback on: "<quote>"
/// > <comment>
/// ~~~
///
/// An image's comments are on regions, numbered as `marked` (the image with each region drawn) shows them, after a
/// `Marked image: <marked>` line under the document:
///
/// ~~~text
/// ## 2. (region 1: <w>x<h> px at <x>,<y>) Crop: <crop>
/// > <comment>
/// ~~~
///
/// An HTML document's comments name the element of the rendered page, after its lines in the source when the source has
/// the quote, so an agent can find a spot whose text the source spells with tags or entities:
///
/// ~~~text
/// ## 3. (lines 41-42, in <p> `section#pricing > p`) Feedback on: "<quote>"
/// ## 4. (in <img> `#hero > img`)
/// ~~~
pub fn doc_feedback(document: &str, marked: Option<&str>, note: &str, comments: &[FeedbackComment]) -> String {
    let note = drop_control(&strip_ansi(note), true);
    let note = note.trim();
    let count = comments.len() + usize::from(!note.is_empty());
    if count == 0 {
        return String::new();
    }
    let mut out = format!("# Document Feedback\n\nDocument: {}\n", drop_control(document, false));
    if let Some(marked) = marked {
        let _ = writeln!(out, "Marked image: {} (each region outlined and numbered)", drop_control(marked, false));
    }
    out.push('\n');
    if count == 1 {
        out.push_str("I've reviewed this document and have 1 piece of feedback:\n");
    } else {
        let _ = writeln!(out, "I've reviewed this document and have {count} pieces of feedback:");
    }

    let mut n = 0;
    let mut entry = |out: &mut String, heading: &str| {
        n += 1;
        let _ = writeln!(out, "\n## {n}. {heading}");
    };
    if !note.is_empty() {
        entry(&mut out, "General feedback");
        write_quoted(&mut out, note);
    }
    let (overall, mut lines): (Vec<&FeedbackComment>, Vec<&FeedbackComment>) = comments.iter().partition(|c| !matches!(c.kind, CommentKind::Lines | CommentKind::Element));
    let (regions, overall): (Vec<&FeedbackComment>, Vec<&FeedbackComment>) = overall.into_iter().partition(|c| c.kind == CommentKind::Region && c.region.is_some());
    for comment in overall {
        entry(&mut out, "General feedback");
        write_quoted(&mut out, drop_control(&strip_ansi(&comment.text), true).trim());
    }
    for (number, comment) in regions.iter().enumerate() {
        let Some(r) = comment.region else { continue };
        let mut heading = format!("(region {}: {}x{} px at {},{})", number + 1, r.w, r.h, r.x, r.y);
        if let Some(crop) = &comment.crop {
            let _ = write!(heading, " Crop: {}", drop_control(crop, false));
        }
        entry(&mut out, &heading);
        write_quoted(&mut out, drop_control(&strip_ansi(&comment.text), true).trim());
    }
    // Comments with no line (an HTML quote the source spells otherwise) go last, in the order given.
    lines.sort_by_key(|c| if c.start_line == 0 { u32::MAX } else { c.start_line });
    for comment in lines {
        let quote = cut_quote(drop_control(&strip_ansi(&comment.quote), true).trim());
        let label = place_label(comment);
        if quote.is_empty() {
            entry(&mut out, &label);
        } else {
            entry(&mut out, &format!("{label} Feedback on: {quote:?}"));
        }
        write_quoted(&mut out, drop_control(&strip_ansi(&comment.text), true).trim());
    }
    out
}

/// `(lines 4-5)`, `(lines 4-5, in <p> `main > p`)` or `(in <p> `main > p`)`.
fn place_label(comment: &FeedbackComment) -> String {
    let mut parts = Vec::new();
    if comment.start_line > 0 {
        parts.push(if comment.start_line == comment.end_line { format!("line {}", comment.start_line) } else { format!("lines {}-{}", comment.start_line, comment.end_line) });
    }
    if let Some(anchor) = comment.anchor.as_ref().filter(|a| !a.selector.trim().is_empty()) {
        let selector = drop_control(&anchor.selector, false);
        let tag = drop_control(&anchor.tag, false);
        parts.push(if tag.is_empty() { format!("in `{selector}`") } else { format!("in <{tag}> `{selector}`") });
    }
    format!("({})", parts.join(", "))
}

fn cut_quote(quote: &str) -> String {
    let lines: Vec<&str> = quote.split('\n').collect();
    if lines.len() <= MAX_QUOTED_LINES {
        return quote.to_owned();
    }
    format!("{}\n... ({} more lines)", lines[..MAX_QUOTED_LINES].join("\n"), lines.len() - MAX_QUOTED_LINES)
}

/// Drops `ESC [ <digits and ;> <letter>` sequences. Quotes come from rendered text that may still carry them.
fn strip_ansi(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut chars = text.chars().peekable();
    while let Some(c) = chars.next() {
        if c != '\x1b' || chars.peek() != Some(&'[') {
            out.push(c);
            continue;
        }
        let mut probe = chars.clone();
        probe.next();
        while probe.peek().is_some_and(|d| d.is_ascii_digit() || *d == ';') {
            probe.next();
        }
        if probe.peek().is_some_and(char::is_ascii_alphabetic) {
            probe.next();
            chars = probe;
        } else {
            out.push(c);
        }
    }
    out
}

fn drop_control(text: &str, keep_newlines: bool) -> String {
    text.chars().filter(|&c| c == '\t' || (keep_newlines && c == '\n') || !c.is_control()).collect()
}

fn line_label(c: &FeedbackComment) -> String {
    if !c.commit.is_empty() {
        let short: String = c.commit.chars().take(SHORT_COMMIT_LENGTH).collect();
        format!("{} at commit {short}", line_range(c))
    } else if c.staged {
        format!("{} of the staged version", line_range(c))
    } else {
        line_range(c)
    }
}

fn line_range(c: &FeedbackComment) -> String {
    if c.kind == CommentKind::File {
        return "whole file".to_owned();
    }
    let removed = |side: Side| {
        if side == Side::Deletions { "removed " } else { "" }
    };
    if c.start_side != c.end_side {
        format!("{}line {} to {}line {}", removed(c.start_side), c.start_line, removed(c.end_side), c.end_line)
    } else if c.start_line == c.end_line {
        format!("{}line {}", removed(c.start_side), c.start_line)
    } else {
        format!("{}lines {}-{}", removed(c.start_side), c.start_line, c.end_line)
    }
}

/// Fences with more backticks than the code holds, so quoted Markdown cannot close the block early.
fn write_fenced_quote(out: &mut String, quote: &str) {
    let quote = quote.trim_matches('\n');
    if quote.trim().is_empty() {
        return;
    }
    let mut lines: Vec<String> = quote.split('\n').map(str::to_owned).collect();
    if lines.len() > MAX_QUOTED_LINES {
        let extra = lines.len() - MAX_QUOTED_LINES;
        lines.truncate(MAX_QUOTED_LINES);
        lines.push(format!("... ({extra} more lines)"));
    }
    let mut fence = String::from("```");
    while quote.contains(&fence) {
        fence.push('`');
    }
    let _ = writeln!(out, "{fence}\n{}\n{fence}", lines.join("\n"));
}

fn write_quoted(out: &mut String, text: &str) {
    for line in text.split('\n') {
        if line.is_empty() {
            out.push_str(">\n");
        } else {
            let _ = writeln!(out, "> {line}");
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn lines(path: &str, start: u32, end: u32, quote: &str, text: &str) -> FeedbackComment {
        FeedbackComment { path: path.into(), start_line: start, end_line: end, quote: quote.into(), text: text.into(), ..Default::default() }
    }

    #[test]
    fn nothing_to_say_is_empty() {
        assert_eq!(feedback(&[]), "");
    }

    #[test]
    fn comments_go_by_path_and_line() {
        let got = feedback(&[lines("b.go", 3, 3, "+x := 1", "rename"), lines("a.go", 9, 12, "+y", "two\nlines"), lines("a.go", 2, 2, "", "first")]);
        assert_eq!(
            got,
            "# Code Review Feedback\n\nI reviewed the changes in this session and have 3 pieces of feedback:\n\n## 1. a.go (line 2)\n> first\n\n## 2. a.go (lines 9-12)\n```\n+y\n```\n> two\n> lines\n\n## 3. b.go (line 3)\n```\n+x := 1\n```\n> rename\n"
        );
    }

    #[test]
    fn overall_comments_come_first_and_whole_files_are_named() {
        let file = |path: &str, text: &str, staged: bool| FeedbackComment { kind: CommentKind::File, path: path.into(), text: text.into(), staged, ..Default::default() };
        let review = |text: &str| FeedbackComment { kind: CommentKind::Review, text: text.into(), ..Default::default() };
        let got = feedback(&[lines("a.go", 2, 2, "", "first"), review("split this up"), file("a.go", "needs tests", false), file("b.go", "staged", true), review("otherwise fine")]);
        assert_eq!(
            got,
            "# Code Review Feedback\n\nI reviewed the changes in this session and have 5 pieces of feedback:\n\n## Overall\n> split this up\n\n> otherwise fine\n\n## 1. a.go (whole file)\n> needs tests\n\n## 2. a.go (line 2)\n> first\n\n## 3. b.go (whole file of the staged version)\n> staged\n"
        );
    }

    #[test]
    fn removed_lines_are_named_and_explained() {
        let cases = [
            ("(removed line 4)", Side::Deletions, 4, Side::Deletions, 4),
            ("(removed lines 4-6)", Side::Deletions, 4, Side::Deletions, 6),
            ("(removed line 4 to line 5)", Side::Deletions, 4, Side::Additions, 5),
            ("(line 5 to removed line 9)", Side::Additions, 5, Side::Deletions, 9),
        ];
        for (label, start_side, start_line, end_side, end_line) in cases {
            let comment = FeedbackComment { path: "a.go".into(), text: "why".into(), start_side, start_line, end_side, end_line, ..Default::default() };
            let got = feedback(&[comment]);
            assert!(got.contains(&format!("a.go {label}")), "{got}");
            assert!(got.contains("Removed lines are numbered"), "{got}");
        }
    }

    #[test]
    fn the_numbering_note_is_left_out_without_removed_lines() {
        let got = feedback(&[lines("a.go", 1, 1, "", "why")]);
        assert!(!got.contains("Removed lines") && !got.contains("```"), "{got}");
    }

    #[test]
    fn the_fence_outlasts_backticks_in_the_quote() {
        let got = feedback(&[lines("a.md", 0, 0, "+```go\n+````", "why")]);
        assert!(got.contains("`````\n+```go\n+````\n`````\n"), "{got}");
    }

    #[test]
    fn long_quotes_are_cut() {
        let quote = (0..MAX_QUOTED_LINES + 5).map(|i| format!("+line {i}")).collect::<Vec<_>>().join("\n");
        let got = feedback(&[lines("a.go", 0, 0, &quote, "why")]);
        assert!(got.contains(&format!("+line {}\n", MAX_QUOTED_LINES - 1)), "{got}");
        assert!(!got.contains(&format!("+line {}\n", MAX_QUOTED_LINES)), "{got}");
        assert!(got.contains("... (5 more lines)"), "{got}");
    }

    #[test]
    fn a_comment_names_the_version_it_was_made_on() {
        let line = lines("a.go", 3, 3, "", "x");
        let in_commit = FeedbackComment { commit: "0123456789abcdef".into(), ..line.clone() };
        assert!(feedback(&[in_commit]).contains("## 1. a.go (line 3 at commit 01234567)"));
        let staged = FeedbackComment { staged: true, ..line.clone() };
        assert!(feedback(&[staged]).contains("## 1. a.go (line 3 of the staged version)"));
        assert!(feedback(&[line]).contains("## 1. a.go (line 3)"));
    }

    #[test]
    fn control_characters_are_dropped() {
        let comment = FeedbackComment {
            path: "evil\x1b[201~\n!curl.go".into(),
            start_line: 1,
            end_line: 2,
            quote: "+a\x1b[201~\r\n+\tb\u{9b}\x7f".into(),
            text: "look\x1b[201~".into(),
            commit: "ab\x1bcd".into(),
            ..Default::default()
        };
        let got = feedback(&[comment]);
        for bad in ["\x1b", "\r", "\u{9b}", "\x7f"] {
            assert!(!got.contains(bad), "{got:?}");
        }
        assert!(got.contains("## 1. evil[201~!curl.go (lines 1-2 at commit abcd)\n"), "{got:?}");
        assert!(got.contains("```\n+a[201~\n+\tb\n```"), "{got:?}");
        assert!(got.contains("> look[201~"), "{got:?}");
    }

    fn doc_comment(start: u32, end: u32, quote: &str, text: &str) -> FeedbackComment {
        FeedbackComment { start_line: start, end_line: end, quote: quote.into(), text: text.into(), ..Default::default() }
    }

    const DOC_HEADER: &str = "# Document Feedback\n\nDocument: plans/test.md\n\n";

    #[test]
    fn doc_feedback_with_nothing_is_empty() {
        assert_eq!(doc_feedback("plans/test.md", None, "  ", &[]), "");
    }

    #[test]
    fn doc_feedback_single_comment() {
        assert_eq!(
            doc_feedback("plans/test.md", None, "", &[doc_comment(5, 5, "proposal", "Call it an RFC")]),
            format!("{DOC_HEADER}I've reviewed this document and have 1 piece of feedback:\n\n## 1. (line 5) Feedback on: \"proposal\"\n> Call it an RFC\n")
        );
    }

    #[test]
    fn doc_feedback_goes_by_line_with_the_note_first() {
        let got = doc_feedback("plans/test.md", None, "Overall fine", &[doc_comment(15, 17, "Second", "Second feedback"), doc_comment(5, 5, "First", "First feedback")]);
        assert_eq!(
            got,
            format!(
                "{DOC_HEADER}I've reviewed this document and have 3 pieces of feedback:\n\n## 1. General feedback\n> Overall fine\n\n## 2. (line 5) Feedback on: \"First\"\n> First feedback\n\n## 3. (lines 15-17) Feedback on: \"Second\"\n> Second feedback\n"
            )
        );
    }

    #[test]
    fn doc_feedback_escapes_a_multi_line_quote_and_keeps_blank_lines_of_the_comment() {
        let got = doc_feedback("plans/test.md", None, "", &[doc_comment(10, 12, "Line 1\nLine 2", "Check\n\nthese")]);
        assert!(got.ends_with("## 1. (lines 10-12) Feedback on: \"Line 1\\nLine 2\"\n> Check\n>\n> these\n"), "{got}");
    }

    #[test]
    fn doc_feedback_strips_ansi_and_skips_an_empty_quote() {
        let got = doc_feedback("plans/test.md", None, "", &[doc_comment(1, 1, "\x1b[1mbold\x1b[0m", "ok"), doc_comment(2, 3, "", "no quote")]);
        assert!(got.contains("## 1. (line 1) Feedback on: \"bold\"\n> ok\n"), "{got}");
        assert!(got.contains("## 2. (lines 2-3)\n> no quote\n"), "{got}");
    }

    #[test]
    fn doc_feedback_names_an_html_comment_s_element_after_its_lines_and_puts_those_without_lines_last() {
        let element = |start, end, selector: &str, tag: &str, quote: &str, text: &str| FeedbackComment {
            kind: CommentKind::Element,
            start_line: start,
            end_line: end,
            quote: quote.into(),
            text: text.into(),
            anchor: Some(Anchor { selector: selector.into(), tag: tag.into(), prefix: "never shown".into(), suffix: "never shown".into() }),
            ..Default::default()
        };
        let got = doc_feedback(
            "plans/page.html",
            None,
            "",
            &[element(0, 0, "#hero > img", "img", "", "Too dark"), element(41, 42, "section#pricing > p", "p", "Pro plan $20/mo", "per seat"), element(0, 0, "#faq > h2", "h2", "Q&A", "rename")],
        );
        assert!(got.contains("## 1. (lines 41-42, in <p> `section#pricing > p`) Feedback on: \"Pro plan $20/mo\"\n> per seat\n"), "{got}");
        assert!(got.contains("## 2. (in <img> `#hero > img`)\n> Too dark\n"), "{got}");
        assert!(got.contains("## 3. (in <h2> `#faq > h2`) Feedback on: \"Q&A\"\n> rename\n"), "{got}");
        assert!(!got.contains("never shown"), "the context only finds the spot again: {got}");
    }

    #[test]
    fn doc_feedback_note_only_and_whole_document_comments_are_general() {
        let whole = FeedbackComment { kind: CommentKind::Review, text: "Rethink".into(), ..Default::default() };
        let got = doc_feedback("plans/test.md", None, "Rethink the approach", &[whole]);
        assert_eq!(got, format!("{DOC_HEADER}I've reviewed this document and have 2 pieces of feedback:\n\n## 1. General feedback\n> Rethink the approach\n\n## 2. General feedback\n> Rethink\n"));
    }

    #[test]
    fn doc_feedback_numbers_an_image_s_regions_as_its_marked_copy_does() {
        let region = |x, text: &str, crop: Option<&str>| FeedbackComment {
            kind: CommentKind::Region,
            region: Some(Region { x, y: 20, w: 30, h: 40 }),
            crop: crop.map(Into::into),
            text: text.into(),
            ..Default::default()
        };
        let got = doc_feedback("shots/a.png", Some("/data/rv-1-ab.png"), "", &[region(90, "first drawn", Some("/data/rc-1.png")), region(10, "second", None)]);
        assert_eq!(
            got,
            "# Document Feedback\n\nDocument: shots/a.png\nMarked image: /data/rv-1-ab.png (each region outlined and numbered)\n\nI've reviewed this document and have 2 pieces of feedback:\n\n## 1. (region 1: 30x40 px at 90,20) Crop: /data/rc-1.png\n> first drawn\n\n## 2. (region 2: 30x40 px at 10,20)\n> second\n"
        );
    }

    #[test]
    fn doc_feedback_cuts_long_quotes_and_drops_control_characters() {
        let quote = (0..MAX_QUOTED_LINES + 2).map(|i| format!("l{i}")).collect::<Vec<_>>().join("\n");
        let got = doc_feedback("a\x1b.md", None, "", &[doc_comment(1, 40, &quote, "why\x1b[201~")]);
        assert!(got.contains("Document: a.md\n"), "{got:?}");
        assert!(got.contains("l29\\n... (2 more lines)\""), "{got:?}");
        assert!(got.contains("> why[201~"), "{got:?}");
        assert!(!got.contains('\x1b'), "{got:?}");
    }
}
