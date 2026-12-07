//! A small diff inside another view's card, such as an agent's edit in the conversation view
//! (t-xrwyv1on). It takes the diff view's pieces: its rows, tints, signs and syntax colours. It has
//! no line numbers, because an edit names its text and not where the text sits in the file. It
//! shows the changed lines with `CONTEXT` lines around them.

use gpui::prelude::FluentBuilder as _;
use gpui::*;

use super::data::{Row, RowKind};
use super::{row_tint, stream};
use crate::settings::{color as c, z};
use crate::ui::{mono, tokens};

/// Unchanged lines kept on each side of a change.
pub const CONTEXT: usize = 2;

/// Past this many line pairs an edit is shown as all of its old text removed and its new text
/// added: the line diff's table grows with both sides, and a change that large reads no better.
const MAX_CELLS: usize = 1_000_000;

#[derive(Clone, Debug, PartialEq)]
pub enum Line {
    Row(Row),
    /// Unchanged lines left out between two changes, or between two edits of one file.
    Gap,
}

fn row(kind: RowKind, text: &str) -> Line {
    Line::Row(Row { kind, text: text.to_owned(), ..Row::default() })
}

/// Every line of `text` as one kind: a new file's content, or a deleted file's.
pub fn all(kind: RowKind, text: &str) -> Vec<Line> {
    text.lines().map(|line| row(kind, line)).collect()
}

/// The line diff of an edit's old and new text, its changes with `CONTEXT` lines around them.
pub fn from_edit(old: &str, new: &str) -> Vec<Line> {
    let (old, new): (Vec<&str>, Vec<&str>) = (old.lines().collect(), new.lines().collect());
    trim_context(line_diff(&old, &new))
}

/// The rows of a unified diff, a gap at each hunk after the first. File headers are skipped.
pub fn from_unified(diff: &str) -> Vec<Line> {
    let mut lines = Vec::new();
    for text in diff.lines() {
        if text.starts_with("@@") {
            if !lines.is_empty() {
                lines.push(Line::Gap);
            }
        } else if text.starts_with("+++") || text.starts_with("---") || text.starts_with("diff ") || text.starts_with("index ") || text.starts_with('\\') {
            continue;
        } else if let Some(added) = text.strip_prefix('+') {
            lines.push(row(RowKind::Addition, added));
        } else if let Some(removed) = text.strip_prefix('-') {
            lines.push(row(RowKind::Deletion, removed));
        } else {
            lines.push(row(RowKind::Context, text.strip_prefix(' ').unwrap_or(text)));
        }
    }
    lines
}

/// Lines added and removed.
pub fn counts(lines: &[Line]) -> (usize, usize) {
    lines.iter().fold((0, 0), |(added, removed), line| match line {
        Line::Row(Row { kind: RowKind::Addition, .. }) => (added + 1, removed),
        Line::Row(Row { kind: RowKind::Deletion, .. }) => (added, removed + 1),
        _ => (added, removed),
    })
}

/// The first `limit` rows (gaps are free), and how many rows are left out.
pub fn clip(lines: &[Line], limit: usize) -> (Vec<Line>, usize) {
    let rows = lines.iter().filter(|l| matches!(l, Line::Row(_))).count();
    let mut kept = Vec::new();
    let mut taken = 0;
    for line in lines {
        if matches!(line, Line::Row(_)) {
            if taken == limit {
                break;
            }
            taken += 1;
        }
        kept.push(line.clone());
    }
    while matches!(kept.last(), Some(Line::Gap)) {
        kept.pop();
    }
    (kept, rows - taken)
}

/// The longest common subsequence of lines, as context, deletion and addition rows in order.
fn line_diff(old: &[&str], new: &[&str]) -> Vec<Line> {
    let prefix = old.iter().zip(new).take_while(|(a, b)| a == b).count();
    let suffix = old[prefix..].iter().rev().zip(new[prefix..].iter().rev()).take_while(|(a, b)| a == b).count();
    let (a, b) = (&old[prefix..old.len() - suffix], &new[prefix..new.len() - suffix]);
    let mut out: Vec<Line> = old[..prefix].iter().map(|l| row(RowKind::Context, l)).collect();
    if a.len().saturating_mul(b.len()) > MAX_CELLS {
        out.extend(a.iter().map(|l| row(RowKind::Deletion, l)));
        out.extend(b.iter().map(|l| row(RowKind::Addition, l)));
    } else {
        // lcs[i][j]: the common lines of a[i..] and b[j..].
        let mut lcs = vec![vec![0u32; b.len() + 1]; a.len() + 1];
        for i in (0..a.len()).rev() {
            for j in (0..b.len()).rev() {
                lcs[i][j] = if a[i] == b[j] { lcs[i + 1][j + 1] + 1 } else { lcs[i + 1][j].max(lcs[i][j + 1]) };
            }
        }
        let (mut i, mut j) = (0, 0);
        while i < a.len() || j < b.len() {
            if i < a.len() && j < b.len() && a[i] == b[j] {
                out.push(row(RowKind::Context, a[i]));
                (i, j) = (i + 1, j + 1);
            } else if j < b.len() && (i == a.len() || lcs[i][j + 1] >= lcs[i + 1][j]) {
                // Removals first: a changed line reads old above new.
                if i < a.len() && lcs[i + 1][j] == lcs[i][j + 1] {
                    out.push(row(RowKind::Deletion, a[i]));
                    i += 1;
                } else {
                    out.push(row(RowKind::Addition, b[j]));
                    j += 1;
                }
            } else {
                out.push(row(RowKind::Deletion, a[i]));
                i += 1;
            }
        }
    }
    out.extend(old[old.len() - suffix..].iter().map(|l| row(RowKind::Context, l)));
    out
}

fn is_change(line: &Line) -> bool {
    matches!(line, Line::Row(Row { kind: RowKind::Addition | RowKind::Deletion, .. }))
}

/// Keeps context lines within `CONTEXT` of a change, with a gap where lines were left out between two changes.
fn trim_context(lines: Vec<Line>) -> Vec<Line> {
    let changes: Vec<usize> = lines.iter().enumerate().filter(|(_, l)| is_change(l)).map(|(i, _)| i).collect();
    let near = |i: usize| changes.iter().any(|&c| c.abs_diff(i) <= CONTEXT);
    let mut out = Vec::new();
    let mut skipped = false;
    for (i, line) in lines.into_iter().enumerate() {
        if near(i) {
            if skipped && !out.is_empty() {
                out.push(Line::Gap);
            }
            skipped = false;
            out.push(line);
        } else {
            skipped = true;
        }
    }
    out
}

/// The rows, tinted and signed as the diff view draws them, with `path`'s syntax colours.
pub fn element(path: &str, lines: &[Line]) -> Div {
    let rows: Vec<Row> = lines.iter().filter_map(|l| if let Line::Row(r) = l { Some(r.clone()) } else { None }).collect();
    let styles = ktrlr_shell::SyntaxStyles(crate::markdown::highlight::syntax_colors());
    let mut spans = stream::highlight_rows(path, &rows, &styles).into_iter();
    div().flex().flex_col().font_family(mono()).text_size(z(tokens::text::DETAIL)).line_height(z(18.0)).children(lines.iter().map(|line| match line {
        Line::Gap => div().pl(z(8.0)).text_color(c("dim")).child("\u{22ef}"),
        Line::Row(r) => {
            let (bg, marker) = row_tint(r.kind);
            div()
                .flex()
                .when_some(bg, |d, bg| d.bg(bg))
                .child(div().flex_none().w(z(16.0)).pl(z(4.0)).text_color(c("dim")).child(marker))
                .child(div().flex_1().min_w_0().pr(z(8.0)).child(StyledText::new(stream::shown_text(&r.text)).with_highlights(spans.next().unwrap_or_default())))
        }
    }))
}

#[cfg(test)]
mod tests {
    use super::{Line, clip, counts, from_edit, from_unified, row_tint};

    fn signs(lines: &[Line]) -> String {
        lines
            .iter()
            .map(|l| match l {
                Line::Gap => "~".to_owned(),
                Line::Row(r) => format!("{}{}", row_tint(r.kind).1, r.text),
            })
            .collect::<Vec<_>>()
            .join("|")
    }

    #[test]
    fn an_edit_shows_its_changed_line_between_its_neighbours() {
        let old = "a\nb\nc\nd\ne\nf\ng";
        let new = "a\nb\nc\nD\ne\nf\ng";
        assert_eq!(signs(&from_edit(old, new)), " b| c|-d|+D| e| f");
    }

    #[test]
    fn far_apart_changes_get_a_gap_and_close_ones_share_their_context() {
        let old = (1..=12).map(|n| n.to_string()).collect::<Vec<_>>().join("\n");
        let new = old.replace("2\n", "two\n").replace("11", "eleven");
        assert_eq!(signs(&from_edit(&old, &new)), " 1|-2|+two| 3| 4|~| 9| 10|-11|+eleven| 12");
        let close = old.replace("5", "five").replace("7", "seven");
        assert_eq!(signs(&from_edit(&old, &close)), " 3| 4|-5|+five| 6|-7|+seven| 8| 9");
    }

    #[test]
    fn a_unified_diff_keeps_its_rows_and_marks_each_later_hunk() {
        let diff = "--- a/x.rs\n+++ b/x.rs\n@@ -1,2 +1,2 @@\n a\n-b\n+B\n@@ -9,1 +9,1 @@\n-y\n+Y\n\\ No newline at end of file\n";
        let lines = from_unified(diff);
        assert_eq!(signs(&lines), " a|-b|+B|~|-y|+Y");
        assert_eq!(counts(&lines), (2, 2));
    }

    #[test]
    fn clipping_counts_rows_not_gaps_and_drops_a_trailing_gap() {
        let lines = from_unified("@@\n+a\n+b\n@@\n+c\n");
        assert_eq!(clip(&lines, 2), (lines[..2].to_vec(), 1));
        assert_eq!(clip(&lines, 9).1, 0);
    }
}
