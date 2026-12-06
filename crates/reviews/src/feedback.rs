use std::fmt::Write;

use gitdiff::Side;

use crate::model::CommentKind;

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
    let removed = |side: Side| if side == Side::Deletions { "removed " } else { "" };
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
}
